#!/usr/bin/env python3
"""Yahoo FinanceとJPXの公開データから、Stock Rankの取込用CSVを作る。

個人利用の任意機能。Yahoo・JPXの利用条件は利用者が確認する。
月ごとのフォルダに calendar.csv・master.csv・bars.csv を置き、最後に READY を置く。
途中で止めても、同じコマンドで続きから再開する。
"""

import argparse
import csv
import io
import json
import math
import os
import re
import sqlite3
import statistics
import sys
import tempfile
import time
import urllib.request
from collections import defaultdict
from collections.abc import Callable
from datetime import date, datetime, timedelta
from pathlib import Path
from urllib.parse import urljoin
from zoneinfo import ZoneInfo

JST = ZoneInfo("Asia/Tokyo")
JPX_PAGE = "https://www.jpx.co.jp/markets/statistics-equities/misc/01.html"
HOLIDAYS = "https://www8.cao.go.jp/chosei/shukujitsu/syukujitsu.csv"
MARKETS = {
    "プライム（内国株式）": "0111",
    "スタンダード（内国株式）": "0112",
    "グロース（内国株式）": "0113",
}
HEADERS = {
    "calendar": ["Date", "HolDiv"],
    "master": ["Date", "Code", "CoName", "Mkt", "S33", "ProdCat"],
    "bars": ["Date", "Code", "O", "H", "L", "C", "Vo", "Va", "AdjFactor"],
}
# 終値の確定後、配信の遅れを見込んだ時刻
CLOSE_HOUR = 17
# 応答なしが続いたときは、銘柄ではなく接続の問題とみなす
MAX_FAILURES = 20
RATE_WAITS = (60, 300, 900)


class Stop(Exception):
    """利用者に伝えて終了する。取得済みの分は残る。"""


# ---- 銘柄一覧・営業日 ----


def download(url: str) -> bytes:
    request = urllib.request.Request(url, headers={"User-Agent": "Mozilla/5.0"})
    with urllib.request.urlopen(request, timeout=30) as response:
        return response.read()


def find_list_url(html: str) -> str:
    """掲載ページから一覧のURLを探す。拡張子や置き場所の変更に備える。"""
    found = re.search(r'href="([^"]*/data_j\.xlsx)"', html)
    if not found:
        raise Stop("JPXの掲載ページに銘柄一覧（data_j.xlsx）が見つかりません")
    return urljoin(JPX_PAGE, found[1])


def parse_list(rows: list[tuple]) -> dict[str, list[str]]:
    """対象3市場の内国株だけを {5文字コード: [名称, 市場, 業種, 品目]} にする。"""
    head = [str(v) for v in rows[0]]
    try:
        code, name, market, sector = (
            head.index(k) for k in ("コード", "銘柄名", "市場・商品区分", "33業種コード")
        )
    except ValueError as e:
        raise Stop(f"JPXの銘柄一覧の列が変わりました: {e}") from e
    out = {}
    for r in rows[1:]:
        c = str(r[code]).strip()
        # 5文字のコードは優先株など。普通株は4文字＋0
        if r[market] in MARKETS and len(c) == 4:
            out[c + "0"] = [str(r[name]), MARKETS[r[market]], str(r[sector]).zfill(4), "011"]
    if not out:
        raise Stop("JPXの銘柄一覧に対象銘柄がありません")
    return out


def fetch_list() -> dict[str, list[str]]:
    import openpyxl

    url = find_list_url(download(JPX_PAGE).decode("utf-8", "replace"))
    book = openpyxl.load_workbook(io.BytesIO(download(url)), read_only=True)
    return parse_list(list(book.worksheets[0].iter_rows(values_only=True)))


def parse_holidays(raw: bytes) -> set[date]:
    out = set()
    for row in csv.reader(io.StringIO(raw.decode("cp932"))):
        if re.fullmatch(r"\d{4}/\d{1,2}/\d{1,2}", row[0] if row else ""):
            out.add(date(*map(int, row[0].split("/"))))
    if not out:
        raise Stop("祝日の一覧を読めません")
    return out


def is_business(day: date, holidays: set[date]) -> bool:
    """東証の休業日は土日・祝日・12月31日〜1月3日。"""
    if day.year > max(holidays).year:
        raise Stop(f"{day.year}年の祝日がまだ公表されていません")
    # 2020年10月1日はシステム障害で終日売買停止
    if day == date(2020, 10, 1):
        return False
    year_end = (day.month, day.day) in ((12, 31), (1, 1), (1, 2), (1, 3))
    return day.weekday() < 5 and day not in holidays and not year_end


# ---- 株価 ----


def number(v: float) -> str:
    return f"{v:.16f}".rstrip("0").rstrip(".")


def is_settled(row: list) -> bool:
    """四本値と出来高がそろった行。終値は翌朝まで空のことがある。"""
    return all(v is not None for v in row[1:6]) and all(v > 0 for v in row[1:5])


def check_splits(rows: list[list]) -> None:
    """分割の調整が抜けている、または途中の日で切れている銘柄を拒否する。

    正しく調整されていれば、分割比と同じ大きさの段差は残らない。
    1割前後の小さな分割は通常の値動きと区別できず、検出できない。
    """
    ratios = [r for r in (abs(math.log(row[6])) for row in rows if row[6]) if r > 0.3]
    priced = [row for row in rows if is_settled(row)] if ratios else []
    for before, after in zip(priced, priced[1:]):
        jump = abs(math.log(after[1] / before[4]))
        if jump > 0.3 and any(abs(jump - r) < 0.2 for r in ratios):
            raise ValueError(f"{after[0]}の前後で分割の調整が合いません")


def to_bars(rows: list[list]) -> dict[str, list[str]]:
    """分割調整済みの行 [日付, 始, 高, 安, 終, 出来高, 分割比] を調整前の値に戻す。

    売買代金は配信されないため、四本値の平均×出来高で近似する。
    出来高0は無約定、値が欠けた行は未取得として扱う。
    """
    check_splits(rows)
    out = {}
    scale = 1.0  # この日より後の分割比の積
    for row in reversed(rows):
        day, *prices, volume, split = row
        factor = number(1 / split) if split else "1"
        if volume == 0:
            out[day] = ["", "", "", "", "", "", factor]
        elif is_settled(row):
            # 呼値の最小単位は0.1円
            raw = [round(v * scale, 1) for v in prices]
            shares = round(volume / scale)
            value = round(sum(raw) / 4 * shares)
            texts = [str(v).removesuffix(".0") for v in raw]
            out[day] = [*texts, str(shares), str(value), factor]
        if split:
            scale *= split
    return dict(sorted(out.items()))


def fill_close(rows: list[list], price: float | None, at: datetime | None) -> None:
    """最終日の終値だけが空なら、同じ日の直近の約定価格で補う。"""
    if not rows or price is None or at is None:
        return
    day, o, h, l, c, *_ = rows[-1]
    if c is None and None not in (o, h, l) and l <= price <= h:
        if at.astimezone(JST).date().isoformat() == day:
            rows[-1][4] = float(price)


def fetch_rows(code: str, start: date) -> list[list]:
    """1銘柄の日足。Yahooにない銘柄は空、制限中と通信障害は例外。"""
    import yfinance as yf
    from yfinance.exceptions import YFTickerMissingError

    yf.config.debug.hide_exceptions = False
    try:
        ticker = yf.Ticker(f"{code[:4]}.T")
        frame = ticker.history(start=start.isoformat(), interval="1d", auto_adjust=False)
        meta = ticker.history_metadata
    except YFTickerMissingError:
        return []
    names = ["Open", "High", "Low", "Close", "Volume", "Stock Splits"]
    out = []
    for stamp, *values in frame[names].itertuples():
        clean = [None if math.isnan(v) else float(v) for v in values]
        out.append([stamp.date().isoformat(), *clean])
    at = meta.get("regularMarketTime")
    if isinstance(at, (int, float)):
        at = datetime.fromtimestamp(at, JST)
    fill_close(out, meta.get("regularMarketPrice"), at)
    return out


def fetch_with_wait(code: str, start: date) -> list[list]:
    from yfinance.exceptions import YFRateLimitError

    for wait in (*RATE_WAITS, None):
        try:
            return fetch_rows(code, start)
        except YFRateLimitError as e:
            if wait is None:
                raise Stop("Yahooの制限が続いています。時間をおいて再実行してください") from e
            say(f"Yahooの制限中です。{wait}秒待ちます")
            time.sleep(wait)
    raise AssertionError


def say(text: str) -> None:
    print(text, file=sys.stderr, flush=True)


def write_atomic(path: Path, text: str) -> None:
    temp = path.with_name(path.name + ".tmp")
    temp.write_text(text, encoding="utf-8")
    os.replace(temp, path)


def is_fresh(path: Path, start: date, target: date) -> bool:
    """基準日まで届いた取得結果は再取得しない。届かない銘柄は3時間後に再取得する。"""
    if not path.exists():
        return False
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except ValueError:
        return False
    if data["start"] > start.isoformat():
        return False
    last = max((r[0] for r in data["rows"] if is_settled(r)), default="")
    return last >= target.isoformat() or time.time() - path.stat().st_mtime < 3 * 3600


def fetch_all(codes: list[str], cache: Path, start: date, target: date, delay: float) -> None:
    todo = [c for c in codes if not is_fresh(cache / f"{c}.json", start, target)]
    say(f"株価: {len(codes)}銘柄のうち{len(todo)}銘柄を取得（約{len(todo) * (delay + 0.5) / 60:.0f}分）")
    failures = 0
    for i, code in enumerate(todo, 1):
        try:
            rows = fetch_with_wait(code, start)
        except Stop:
            raise
        except Exception as e:  # yfinanceと通信層の例外は種類が定まらない
            say(f"  {code}: 取得失敗 {type(e).__name__}: {e}")
            failures += 1
            if failures >= MAX_FAILURES:
                raise Stop(f"{MAX_FAILURES}銘柄続けて失敗しました。接続を確認してください") from e
        else:
            failures = 0
            body = json.dumps({"start": start.isoformat(), "rows": rows})
            write_atomic(cache / f"{code}.json", body)
        if i % 100 == 0:
            say(f"  {i}/{len(todo)}")
        if i < len(todo):
            time.sleep(delay)


# ---- 既存の株価DB ----


class PriceDb:
    """調整前の株価と分割比を持つSQLite。読み取り専用で開く。

    stock_prices(ticker, date, raw_open, raw_high, raw_low, raw_close, raw_volume, split)
    """

    def __init__(self, path: Path):
        self.db = sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True)

    def last_days(self, codes: list[str]) -> dict[str, str]:
        """調整前の株価がある銘柄と、その最終日。"""
        sql = "SELECT max(date) FROM stock_prices WHERE ticker=? AND raw_close IS NOT NULL"
        found = {c: self.db.execute(sql, (c[:4],)).fetchone()[0] for c in codes}
        return {c: d for c, d in found.items() if d}

    def rows(self, code: str, start: date) -> list[list]:
        """fetch_rows と同じ、分割調整済みの行にそろえる。"""
        found = self.db.execute(
            "SELECT date,raw_open,raw_high,raw_low,raw_close,raw_volume,split FROM stock_prices"
            " WHERE ticker=? AND date>=? AND raw_close IS NOT NULL ORDER BY date DESC",
            (code[:4], start.isoformat()),
        )
        out = []
        scale = 1.0  # この日より後の分割比の積
        for day, *prices, volume, split in found:
            adjusted = [None if v is None else v / scale for v in prices]
            out.append([day, *adjusted, None if volume is None else volume * scale, split or 0.0])
            scale *= split or 1.0
        return out[::-1]


# ---- 書き出し ----


def plan_days(holidays: set[date], start: date, target: date) -> tuple[dict, dict]:
    """月ごとのカレンダーと営業日。最後の月には30日先までのカレンダーを含める。"""
    calendar, business = defaultdict(dict), defaultdict(list)
    day = start
    while day <= target + timedelta(days=30):
        month = min(day, target).isoformat()[:7]
        open_day = is_business(day, holidays)
        calendar[month][(day.isoformat(),)] = ["1" if open_day else "0"]
        if open_day and day <= target:
            business[month].append(day.isoformat())
        day += timedelta(days=1)
    return calendar, business


def export(
    out: Path,
    listing: dict[str, list[str]],
    load: Callable[[str], list[list]],
    holidays: set[date],
    start: date,
    target: date,
) -> tuple[list[str], list[str]]:
    """月ごとに書き出し、更新した月と、使わなかった銘柄の説明を返す。

    長い期間でもメモリに収まるよう、日足は月別の一時ファイルを経由する。
    """
    calendar, business = plan_days(holidays, start, target)
    first, notes, changed = {}, [], []
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out) as temp:
        paths = {m: Path(temp) / m for m in calendar}
        files = {m: p.open("w", encoding="utf-8", newline="") for m, p in paths.items()}
        try:
            writers = {m: csv.writer(f) for m, f in files.items()}
            for w in writers.values():
                w.writerow(HEADERS["bars"])
            days = {d for v in business.values() for d in v}
            for code, info in listing.items():
                rows = load(code)
                # 上場前の日は一覧に入れない。株価がない銘柄は欠落として数える
                first[code] = rows[0][0] if rows else ""
                if not rows:
                    notes.append(f"{code} {info[0]}: 株価なし")
                    continue
                try:
                    bars = to_bars(rows)
                except ValueError as e:
                    notes.append(f"{code} {info[0]}: {e}")
                    continue
                for d, values in bars.items():
                    if d in days:
                        writers[d[:7]].writerow([d, code, *values])
        finally:
            for f in files.values():
                f.close()
        for m in sorted(calendar):
            tables = {
                "calendar": calendar[m],
                "master": {
                    (d, c): info for d in business[m] for c, info in listing.items() if d >= first[c]
                },
                "bars": read_csv(paths[m], 2),
            }
            if write_month(out / m, tables):
                changed.append(m)
    return changed, notes


def read_csv(path: Path, keys: int) -> dict[tuple, list[str]]:
    if not path.exists():
        return {}
    with path.open(encoding="utf-8", newline="") as f:
        return {tuple(r[:keys]): r[keys:] for r in list(csv.reader(f))[1:]}


def write_month(folder: Path, tables: dict) -> bool:
    """書き出し済みの行は変えず、足りない行だけを加える。変更があれば真。"""
    texts = {}
    for kind, header in HEADERS.items():
        old = read_csv(folder / f"{kind}.csv", 1 if kind == "calendar" else 2)
        # 祝日は後から変わり得るため、カレンダーだけは新しい値を使う
        merged = {**old, **tables[kind]} if kind == "calendar" else {**tables[kind], **old}
        buffer = io.StringIO()
        writer = csv.writer(buffer, lineterminator="\n")
        writer.writerow(header)
        writer.writerows([*k, *merged[k]] for k in sorted(merged))
        texts[kind] = buffer.getvalue()
    ready = folder / "READY"
    same = all(
        (folder / f"{k}.csv").exists() and (folder / f"{k}.csv").read_text("utf-8") == t
        for k, t in texts.items()
    )
    if same and ready.exists():
        return False
    folder.mkdir(parents=True, exist_ok=True)
    ready.unlink(missing_ok=True)
    for kind, text in texts.items():
        write_atomic(folder / f"{kind}.csv", text)
    ready.touch()
    return True


def last_target(now: datetime, holidays: set[date]) -> date:
    """終値が確定した直近の営業日。"""
    day = now.date() if now.hour >= CLOSE_HOUR else now.date() - timedelta(days=1)
    while not is_business(day, holidays):
        day -= timedelta(days=1)
    return day


def run(args: argparse.Namespace) -> None:
    out, cache = args.out.expanduser(), args.cache.expanduser()
    cache.mkdir(parents=True, exist_ok=True)
    holidays = parse_holidays(download(HOLIDAYS))
    target = last_target(datetime.now(JST), holidays)
    listing = fetch_list()
    if args.codes:
        wanted = [c if len(c) == 5 else c + "0" for c in args.codes.split(",")]
        if unknown := [c for c in wanted if c not in listing]:
            raise Stop(f"銘柄一覧にありません: {', '.join(unknown)}")
        listing = {c: listing[c] for c in wanted}
    db = PriceDb(args.db.expanduser()) if args.db else None
    stored = db.last_days(list(listing)) if db else {}
    if db:
        if not stored:
            raise Stop("株価DBに対象銘柄の調整前の株価がありません")
        # 更新途中のDBで一部の銘柄だけの日を書き出さないよう、最も多い最終日に合わせる
        last = date.fromisoformat(statistics.mode(stored.values()))
        if last < target:
            say(f"株価DBは{last}までです（直近の営業日は{target}）")
            target = last
        say(f"株価DB: {len(stored)}銘柄を使用。DBにない銘柄はYahooから取得します")
    start = (target - timedelta(days=args.days)).replace(day=1)
    say(f"期間: {start}〜{target}、銘柄: {len(listing)}件")
    fetch_all([c for c in listing if c not in stored], cache, start, target, args.delay)

    def load(code: str) -> list[list]:
        if db and code in stored:
            return db.rows(code, start)
        path = cache / f"{code}.json"
        if not path.exists():
            return []
        rows = json.loads(path.read_text(encoding="utf-8"))["rows"]
        # 分割の戻しには基準日より後の行も要るため、除外は書き出し時に行う
        return [r for r in rows if r[0] >= start.isoformat()]

    say("CSVを書き出します")
    changed, notes = export(out, listing, load, holidays, start, target)
    for n in notes[:30]:
        say(f"  {n}")
    if len(notes) > 30:
        say(f"  ほか{len(notes) - 30}件")
    say(f"完了: {out}（更新した月 {len(changed)}、株価を使えない銘柄 {len(notes)}）")


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--out", type=Path, required=True, help="自動取込フォルダ")
    p.add_argument(
        "--cache", type=Path, default=Path("~/.cache/stockrank-yahoo"), help="取得結果の保存先"
    )
    p.add_argument("--days", type=int, default=730, help="さかのぼる日数（初期値730）")
    p.add_argument("--delay", type=float, default=5, help="取得間隔の秒数（1以上、初期値5）")
    p.add_argument("--codes", help="試用する銘柄。例 7203,9432。本番とは別の --out を使う")
    p.add_argument("--db", type=Path, help="Yahooの代わりに使う株価DB（SQLite、調整前の raw_* 列が必要）")
    args = p.parse_args()
    if args.delay < 1 or args.days < 1:
        p.error("--delay と --days は1以上です")
    try:
        run(args)
    except (Stop, OSError, sqlite3.Error) as e:
        say(f"中止: {e}")
        return 1
    except KeyboardInterrupt:
        say("中断しました。同じコマンドで続きから再開します")
        return 130
    return 0


if __name__ == "__main__":
    sys.exit(main())
