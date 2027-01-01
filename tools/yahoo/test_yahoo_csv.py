"""架空データによる単体テスト。通信しない。"""

import json
import sqlite3
import tempfile
import unittest
from datetime import date, datetime
from pathlib import Path

import yahoo_csv as y

HOLIDAYS = {date(2026, 11, 23), date(2027, 1, 1), date(2027, 1, 11)}
INFO = ["架空", "0111", "3600", "011"]


def row(day, price, volume=100.0, split=0.0):
    return [day, price, price, price, price, volume, split]


class Calendar(unittest.TestCase):
    def test_year_end_weekends_and_holidays_are_closed(self):
        closed = ["2026-11-23", "2026-12-05", "2026-12-31", "2027-01-01", "2027-01-11"]
        closed.append("2020-10-01")
        for d in closed:
            self.assertFalse(y.is_business(date.fromisoformat(d), HOLIDAYS), d)
        for d in ["2026-12-30", "2027-01-04"]:
            self.assertTrue(y.is_business(date.fromisoformat(d), HOLIDAYS), d)

    def test_unpublished_year_is_rejected(self):
        with self.assertRaises(y.Stop):
            y.is_business(date(2028, 1, 4), HOLIDAYS)

    def test_target_excludes_unsettled_session(self):
        at = lambda h: y.last_target(datetime(2026, 12, 2, h, tzinfo=y.JST), HOLIDAYS)
        self.assertEqual(at(15), date(2026, 12, 1))
        self.assertEqual(at(17), date(2026, 12, 2))


class Listing(unittest.TestCase):
    def test_keeps_domestic_common_stock(self):
        head = ("日付", "コード", "銘柄名", "市場・商品区分", "33業種コード")
        rows = [
            head,
            (1, 1301, "架空A", "プライム（内国株式）", 50),
            (1, "130A", "架空B", "グロース（内国株式）", "3250"),
            (1, "25935", "優先株", "プライム（内国株式）", "3050"),
            (1, "1305", "投信", "ETF・ETN", "-"),
        ]
        got = y.parse_list(rows)
        self.assertEqual(sorted(got), ["13010", "130A0"])
        self.assertEqual(got["13010"], ["架空A", "0111", "0050", "011"])

    def test_changed_columns_or_page_are_rejected(self):
        with self.assertRaises(y.Stop):
            y.parse_list([("コード", "名称")])
        with self.assertRaises(y.Stop):
            y.find_list_url("<html></html>")


class Bars(unittest.TestCase):
    def test_restores_prices_before_each_split(self):
        got = y.to_bars(
            [
                row("2026-12-01", 100.0, 600.0),
                row("2026-12-02", 101.0, 600.0, 3.0),
                row("2026-12-03", 102.0, 600.0, 2.0),
            ]
        )
        self.assertEqual(got["2026-12-01"][3:], ["600", "100", "60000", "1"])
        self.assertEqual(got["2026-12-02"][3:], ["202", "300", "60600", repr(1 / 3)])
        self.assertEqual(got["2026-12-03"][3:], ["102", "600", "61200", "0.5"])

    def test_no_trade_is_blank_but_keeps_factor(self):
        got = y.to_bars([row("2026-12-01", 100.0, 0.0), row("2026-12-02", 100.0, 0.0, 2.0)])
        self.assertEqual(got["2026-12-01"], [""] * 6 + ["1"])
        self.assertEqual(got["2026-12-02"], [""] * 6 + ["0.5"])

    def test_missing_split_adjustment_is_rejected(self):
        with self.assertRaises(ValueError):
            y.to_bars([row("2026-12-01", 1000.0), row("2026-12-02", 100.0, 100.0, 10.0)])
        # 直前の1日だけ調整され、それより前は未調整
        with self.assertRaises(ValueError):
            y.to_bars(
                [
                    row("2026-12-01", 300.0),
                    row("2026-12-02", 100.0),
                    row("2026-12-03", 101.0, 100.0, 3.0),
                ]
            )

    def test_large_move_without_matching_split_is_kept(self):
        got = y.to_bars([row("2026-12-01", 100.0), row("2026-12-02", 150.0, 100.0, 10.0)])
        self.assertEqual(len(got), 2)

    def test_partial_row_is_missing_not_no_trade(self):
        partial = ["2026-12-02", 10.0, 11.0, 9.0, None, 500.0, 0.0]
        self.assertEqual(list(y.to_bars([row("2026-12-01", 10.0), partial])), ["2026-12-01"])

    def test_blank_close_is_filled_only_from_the_same_day(self):
        def fill(price, at):
            rows = [["2026-12-02", 10.0, 11.0, 9.0, None, 500.0, 0.0]]
            y.fill_close(rows, price, at)
            return rows[0][4]

        at = datetime(2026, 12, 2, 15, 30, tzinfo=y.JST)
        self.assertEqual(fill(10.5, at), 10.5)
        self.assertIsNone(fill(10.5, at.replace(day=3)))
        self.assertIsNone(fill(12.0, at))
        self.assertIsNone(fill(None, at))


class Database(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.path = Path(temp.name) / "株価 1.db"
        db = sqlite3.connect(self.path)
        db.execute(
            "CREATE TABLE stock_prices(ticker,date,raw_open,raw_high,raw_low,raw_close,raw_volume,split)"
        )
        rows = [
            ("1001", "2026-11-30", *[590.0] * 4, 100, 0.0),
            ("1001", "2026-12-01", *[600.0] * 4, 100, 0.0),
            ("1001", "2026-12-02", *[202.0] * 4, 300, 3.0),
            ("1001", "2026-12-03", *[102.0] * 4, 600, 2.0),
            ("1002", "2026-12-03", *[None] * 6),
        ]
        db.executemany("INSERT INTO stock_prices VALUES(?,?,?,?,?,?,?,?)", rows)
        db.commit()
        db.close()
        self.db = y.PriceDb(self.path)
        self.addCleanup(self.db.db.close)

    def test_raw_prices_survive_the_round_trip(self):
        got = y.to_bars(self.db.rows("10010", date(2026, 12, 1)))
        self.assertEqual(list(got), ["2026-12-01", "2026-12-02", "2026-12-03"])
        self.assertEqual(got["2026-12-01"][3:], ["600", "100", "60000", "1"])
        self.assertEqual(got["2026-12-02"][3:], ["202", "300", "60600", repr(1 / 3)])
        self.assertEqual(got["2026-12-03"][3:], ["102", "600", "61200", "0.5"])

    def test_stock_without_raw_prices_is_left_to_yahoo(self):
        got = self.db.last_days(["10010", "10020", "10030"])
        self.assertEqual(got, {"10010": "2026-12-03"})

    def test_database_is_read_only_and_must_exist(self):
        with self.assertRaises(sqlite3.OperationalError):
            self.db.db.execute("DELETE FROM stock_prices")
        with self.assertRaises(sqlite3.OperationalError):
            y.PriceDb(self.path.with_name("none.db"))
        self.assertFalse(self.path.with_name("none.db").exists())


class Output(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.out = Path(temp.name) / "out"

    def export(self, prices, start="2026-12-01"):
        return y.export(
            self.out,
            {c: INFO for c in prices},
            lambda c: prices[c],
            HOLIDAYS,
            date.fromisoformat(start),
            date(2026, 12, 3),
        )

    def table(self, kind, month="2026-12"):
        return y.read_csv(self.out / month / f"{kind}.csv", 1 if kind == "calendar" else 2)

    def test_unlisted_days_are_omitted_and_missing_stock_is_counted(self):
        rows = [row("2026-12-02", 10.0), row("2026-12-03", 10.0), row("2026-12-04", 9.0)]
        _, notes = self.export({"10010": rows, "10020": []})
        master = self.table("master")
        self.assertEqual([d for d, c in master if c == "10010"], ["2026-12-02", "2026-12-03"])
        self.assertEqual(sum(c == "10020" for _, c in master), 3)
        self.assertEqual(len(self.table("bars")), 2)
        self.assertEqual(len(notes), 1)
        self.assertIn(("2027-01-02",), self.table("calendar"))

    def test_each_month_has_its_own_folder(self):
        rows = [row("2026-11-30", 10.0), row("2026-12-01", 11.0)]
        changed, _ = self.export({"10010": rows}, start="2026-11-01")
        self.assertEqual(changed, ["2026-11", "2026-12"])
        self.assertEqual(list(self.table("bars", "2026-11")), [("2026-11-30", "10010")])
        self.assertEqual(len(self.table("calendar", "2026-11")), 30)

    def test_rewrite_keeps_rows_adds_missing_and_marks_ready_last(self):
        first = {"10010": [row("2026-12-01", 10.0)], "10020": []}
        self.assertEqual(self.export(first)[0], ["2026-12"])
        self.assertTrue((self.out / "2026-12" / "READY").exists())
        self.assertEqual(self.export(first)[0], [])
        # 10010は上場廃止で一覧から消え、10020が後から取得できた
        self.assertEqual(self.export({"10020": [row("2026-12-01", 20.0)]})[0], ["2026-12"])
        self.assertEqual(sorted(c for _, c in self.table("bars")), ["10010", "10020"])

    def test_cache_is_reused_only_when_it_reaches_target(self):
        with tempfile.TemporaryDirectory() as d:
            path = Path(d) / "a.json"
            start, target = date(2026, 12, 1), date(2026, 12, 3)
            self.assertFalse(y.is_fresh(path, start, target))
            # 3日は終値が未着
            rows = [row("2026-12-02", 1.0), ["2026-12-03", 1.0, 1.0, 1.0, None, 5.0, 0.0]]
            path.write_text(json.dumps({"start": "2026-12-01", "rows": rows}))
            self.assertTrue(y.is_fresh(path, start, target))
            y.os.utime(path, (0, 0))
            self.assertFalse(y.is_fresh(path, start, target))
            self.assertTrue(y.is_fresh(path, start, date(2026, 12, 2)))
            self.assertFalse(y.is_fresh(path, date(2026, 11, 1), date(2026, 12, 2)))


if __name__ == "__main__":
    unittest.main()
