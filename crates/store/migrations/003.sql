-- 公表日と取得日を分離する。開示と訂正は追記し、当時の入力を残す。
CREATE TABLE market_events (
    id INTEGER PRIMARY KEY,
    source TEXT NOT NULL,
    code TEXT NOT NULL,
    kind TEXT NOT NULL CHECK(kind IN ('review','arranged','earnings')),
    reference TEXT NOT NULL,
    published_at TEXT NOT NULL,
    fetched_at TEXT NOT NULL,
    body TEXT NOT NULL,
    UNIQUE(source, code, kind, reference, published_at)
);
CREATE INDEX events_by_time ON market_events(source,published_at);
-- 開示0件の日も取得済みにする。
CREATE TABLE financial_fetches (
    source TEXT NOT NULL,
    day TEXT NOT NULL,
    fetched_at TEXT NOT NULL,
    rows INTEGER NOT NULL,
    PRIMARY KEY (source,day)
);
-- 計算の開始前に条件を固定。完了した試行だけが成績を持つ。
CREATE TABLE backtest_plans (
    id INTEGER PRIMARY KEY,
    created_at TEXT NOT NULL,
    params TEXT NOT NULL,
    evaluation_from TEXT NOT NULL,
    evaluation_to TEXT NOT NULL,
    result_id INTEGER UNIQUE REFERENCES backtests(id)
);
PRAGMA user_version = 3;
