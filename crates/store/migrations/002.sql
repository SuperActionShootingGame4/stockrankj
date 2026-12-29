-- 試作版の表は内容を残したまま改名する。
ALTER TABLE inputs RENAME TO legacy_inputs;
ALTER TABLE runs RENAME TO legacy_runs;
ALTER TABLE requests RENAME TO legacy_requests;
ALTER TABLE receipts RENAME TO legacy_receipts;
ALTER TABLE documents RENAME TO legacy_documents;
ALTER TABLE approvals RENAME TO legacy_approvals;
ALTER TABLE closed RENAME TO legacy_closed;
ALTER TABLE results RENAME TO legacy_results;
ALTER TABLE config RENAME TO legacy_config;

-- 市場データ。日付・種別ごとに、内容が変わったときだけ新しい版を加える。
CREATE TABLE imports(
  id INTEGER PRIMARY KEY AUTOINCREMENT, source TEXT NOT NULL, origin TEXT NOT NULL,
  digest TEXT NOT NULL, fetched_at TEXT NOT NULL, rows INTEGER NOT NULL, result TEXT NOT NULL);
CREATE INDEX imports_digest ON imports(source,digest);
CREATE TABLE import_days(
  import_id INTEGER NOT NULL REFERENCES imports(id), source TEXT NOT NULL, kind TEXT NOT NULL,
  day TEXT NOT NULL, sha TEXT NOT NULL, rows INTEGER NOT NULL,
  PRIMARY KEY(source,kind,day,import_id)) WITHOUT ROWID;
CREATE TABLE calendar(
  import_id INTEGER NOT NULL REFERENCES imports(id), day TEXT NOT NULL, hol TEXT NOT NULL,
  PRIMARY KEY(import_id,day)) WITHOUT ROWID;
CREATE TABLE instruments(
  import_id INTEGER NOT NULL REFERENCES imports(id), day TEXT NOT NULL, code TEXT NOT NULL,
  name TEXT NOT NULL, market TEXT NOT NULL, s33 TEXT NOT NULL, product TEXT NOT NULL, s33name TEXT NOT NULL,
  PRIMARY KEY(import_id,day,code)) WITHOUT ROWID;
CREATE TABLE bars(
  import_id INTEGER NOT NULL REFERENCES imports(id), day TEXT NOT NULL, code TEXT NOT NULL,
  o TEXT NOT NULL, h TEXT NOT NULL, l TEXT NOT NULL, c TEXT NOT NULL,
  vo TEXT NOT NULL, va TEXT NOT NULL, factor TEXT NOT NULL,
  PRIMARY KEY(import_id,day,code)) WITHOUT ROWID;
CREATE INDEX bars_code ON bars(code,day);
CREATE TABLE snapshots(id TEXT PRIMARY KEY, source TEXT NOT NULL, first_day TEXT NOT NULL,
  last_day TEXT NOT NULL, created_at TEXT NOT NULL);
CREATE TABLE snapshot_parts(snapshot_id TEXT NOT NULL REFERENCES snapshots(id), kind TEXT NOT NULL,
  day TEXT NOT NULL, import_id INTEGER NOT NULL REFERENCES imports(id),
  PRIMARY KEY(snapshot_id,kind,day)) WITHOUT ROWID;
CREATE TABLE sessions(id INTEGER PRIMARY KEY, day TEXT NOT NULL, open TEXT NOT NULL, close TEXT NOT NULL, at TEXT NOT NULL);
CREATE TABLE drop_confirmations(id INTEGER PRIMARY KEY, source TEXT NOT NULL, day TEXT NOT NULL,
  market TEXT NOT NULL, version TEXT NOT NULL, reason TEXT NOT NULL, at TEXT NOT NULL,
  UNIQUE(source,day,market,version));

-- 一次予測と実績
CREATE TABLE runs(
  run_id TEXT PRIMARY KEY, mode TEXT NOT NULL CHECK(mode IN ('live','demo','late')), day TEXT NOT NULL,
  buy_day TEXT NOT NULL, eval_day TEXT NOT NULL, entry_at TEXT, decided_at TEXT NOT NULL,
  state TEXT NOT NULL, source TEXT NOT NULL, snapshot_id TEXT REFERENCES snapshots(id),
  settings TEXT NOT NULL, app_version TEXT NOT NULL, candidates INTEGER NOT NULL,
  context TEXT, exclusions TEXT NOT NULL, quality TEXT NOT NULL, warnings TEXT NOT NULL);
CREATE INDEX runs_day ON runs(day);
CREATE TABLE models(run_id TEXT NOT NULL REFERENCES runs(run_id), kind TEXT NOT NULL, body TEXT NOT NULL,
  PRIMARY KEY(run_id,kind)) WITHOUT ROWID;
CREATE TABLE predictions(
  run_id TEXT NOT NULL REFERENCES runs(run_id), code TEXT NOT NULL, seq INTEGER NOT NULL, rank INTEGER,
  reason TEXT NOT NULL, body TEXT NOT NULL, PRIMARY KEY(run_id,code)) WITHOUT ROWID;
CREATE INDEX predictions_code ON predictions(code);
CREATE TABLE outcome_versions(run_id TEXT NOT NULL REFERENCES runs(run_id), version INTEGER NOT NULL,
  snapshot_id TEXT, digest TEXT NOT NULL, at TEXT NOT NULL, PRIMARY KEY(run_id,version)) WITHOUT ROWID;
CREATE TABLE outcomes(run_id TEXT NOT NULL, version INTEGER NOT NULL, code TEXT NOT NULL,
  trade_state TEXT NOT NULL, price_state TEXT NOT NULL, trade REAL, price REAL,
  PRIMARY KEY(run_id,version,code), FOREIGN KEY(run_id,version) REFERENCES outcome_versions(run_id,version)) WITHOUT ROWID;
CREATE TABLE run_history(seq INTEGER PRIMARY KEY AUTOINCREMENT, mode TEXT NOT NULL, day TEXT NOT NULL,
  old_run TEXT, new_run TEXT NOT NULL REFERENCES runs(run_id), decided_at TEXT NOT NULL);
CREATE TABLE active_runs(mode TEXT NOT NULL, day TEXT NOT NULL, run_id TEXT NOT NULL REFERENCES runs(run_id),
  seq INTEGER NOT NULL REFERENCES run_history(seq), PRIMARY KEY(mode,day)) WITHOUT ROWID;
CREATE TABLE settings(id INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT NOT NULL, body TEXT NOT NULL);
CREATE TABLE favorites(code TEXT PRIMARY KEY, at TEXT NOT NULL) WITHOUT ROWID;

-- AI連携
CREATE TABLE analysis_requests(
  run_id TEXT NOT NULL REFERENCES runs(run_id), snapshot_id TEXT NOT NULL, seq INTEGER NOT NULL REFERENCES run_history(seq),
  context TEXT NOT NULL, instruction_version TEXT NOT NULL, instruction TEXT NOT NULL,
  state TEXT NOT NULL, publish TEXT NOT NULL, created_at TEXT NOT NULL, ended_at TEXT,
  PRIMARY KEY(run_id,snapshot_id));
CREATE TABLE ai_reviews(
  receipt_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, snapshot_id TEXT NOT NULL, client TEXT NOT NULL,
  channel TEXT NOT NULL, model TEXT NOT NULL, service TEXT NOT NULL DEFAULT '不明', received_at TEXT NOT NULL, checked_at TEXT NOT NULL,
  state TEXT NOT NULL, note TEXT NOT NULL, review TEXT NOT NULL, preview TEXT NOT NULL, document BLOB,
  UNIQUE(run_id,snapshot_id,client),
  FOREIGN KEY(run_id,snapshot_id) REFERENCES analysis_requests(run_id,snapshot_id));
CREATE TABLE ai_review_rows(receipt_id TEXT NOT NULL REFERENCES ai_reviews(receipt_id), code TEXT NOT NULL,
  decision TEXT NOT NULL, target_delta_bp INTEGER NOT NULL, trade_delta_bp INTEGER NOT NULL,
  reason TEXT NOT NULL, sources TEXT NOT NULL, PRIMARY KEY(receipt_id,code)) WITHOUT ROWID;
CREATE TABLE selection_versions(
  id INTEGER PRIMARY KEY AUTOINCREMENT, op_id TEXT NOT NULL UNIQUE, digest TEXT NOT NULL,
  seq INTEGER NOT NULL REFERENCES run_history(seq), run_id TEXT NOT NULL REFERENCES runs(run_id),
  snapshot_id TEXT, parent INTEGER NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('base','ai')),
  operated_at TEXT NOT NULL, decided_at TEXT NOT NULL, targets INTEGER NOT NULL, remaining INTEGER NOT NULL);
CREATE TABLE selection_rows(selection_id INTEGER NOT NULL REFERENCES selection_versions(id), code TEXT NOT NULL,
  seq INTEGER NOT NULL, source TEXT NOT NULL, receipt_id TEXT REFERENCES ai_reviews(receipt_id),
  base_target REAL NOT NULL, base_trade REAL NOT NULL, verified INTEGER NOT NULL, body TEXT NOT NULL,
  PRIMARY KEY(selection_id,code)) WITHOUT ROWID;
CREATE TABLE evaluation_sets(day TEXT PRIMARY KEY, state TEXT NOT NULL, run_id TEXT, seq INTEGER,
  selection_id INTEGER, compare_snapshot TEXT, receipts TEXT NOT NULL, ordering TEXT NOT NULL,
  entry_at TEXT, decided_at TEXT NOT NULL);
CREATE TABLE backtests(id INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT NOT NULL, params TEXT NOT NULL, body TEXT NOT NULL);
CREATE TABLE jobs(id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, day TEXT, started_at TEXT NOT NULL,
  ended_at TEXT, status TEXT NOT NULL, code TEXT, message TEXT, run_id TEXT);
CREATE TABLE audit_events(id INTEGER PRIMARY KEY AUTOINCREMENT, at TEXT NOT NULL, event TEXT NOT NULL, detail TEXT NOT NULL);

-- 確定済みの記録は書き換えさせない。
CREATE TRIGGER runs_fixed BEFORE UPDATE ON runs BEGIN SELECT RAISE(ABORT,'runs are immutable'); END;
CREATE TRIGGER predictions_fixed BEFORE UPDATE ON predictions BEGIN SELECT RAISE(ABORT,'predictions are immutable'); END;
CREATE TRIGGER selections_fixed BEFORE UPDATE ON selection_versions BEGIN SELECT RAISE(ABORT,'selections are immutable'); END;
CREATE TRIGGER selection_rows_fixed BEFORE UPDATE ON selection_rows BEGIN SELECT RAISE(ABORT,'selections are immutable'); END;
CREATE TRIGGER evaluation_fixed BEFORE UPDATE ON evaluation_sets BEGIN SELECT RAISE(ABORT,'evaluation sets are immutable'); END;
CREATE TRIGGER history_fixed BEFORE UPDATE ON run_history BEGIN SELECT RAISE(ABORT,'history is immutable'); END;
CREATE TRIGGER review_fixed BEFORE UPDATE OF review,checked_at,received_at,channel ON ai_reviews
  BEGIN SELECT RAISE(ABORT,'reviews are immutable'); END;
PRAGMA user_version=2;
