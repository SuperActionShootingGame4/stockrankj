#!/usr/bin/env python3
"""性能測定。使い方: python3 packaging/perf.py 作業フォルダ [銘柄数]

人工データを作り、4コアに制限して日次計算と一覧表示を3回ずつ測る。
作業フォルダは残す。株価は架空で、外部への通信はしない。
"""
import datetime, json, os, pathlib, subprocess, sys, threading, time

ROOT = pathlib.Path(__file__).resolve().parent.parent
BIN = ROOT / "target/release"
W = pathlib.Path(sys.argv[1]).resolve()
CODES = sys.argv[2] if len(sys.argv) > 2 else "4000"
CORES = set(sorted(os.sched_getaffinity(0))[:4])
TODAY = datetime.date.today()
LAST = TODAY - datetime.timedelta(days=1)
while LAST.weekday() > 4:
    LAST -= datetime.timedelta(days=1)
env = dict(os.environ, LC_ALL="C.UTF-8", QT_QPA_PLATFORM="offscreen", QT_LOGGING_RULES="qml.debug=true", QT_FORCE_STDERR_LOGGING="1")
for k, d in dict(CONFIG_HOME="config", DATA_HOME="data", STATE_HOME="state", CACHE_HOME="cache", RUNTIME_DIR="run").items():
    (W / d).mkdir(parents=True, exist_ok=True, mode=0o700)
    env[f"XDG_{k}"] = str(W / d)


def tree(pid):
    out = [pid]
    for p in out:
        for t in pathlib.Path(f"/proc/{p}/task").glob("*/children"):
            try:
                out += map(int, t.read_text().split())
            except OSError:
                pass
    return out


def rss(pid):
    total = 0
    for p in tree(pid):
        try:
            total += next(int(l.split()[1]) for l in open(f"/proc/{p}/status") if l.startswith("VmRSS"))
        except (OSError, StopIteration):
            pass
    return total


def run(name, *args):
    """所要時間と、子を含むプロセス群の合計ピークメモリ（20ミリ秒ごとの実測）を返す。"""
    t = time.monotonic()
    p = subprocess.Popen([BIN / name, *args], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                         preexec_fn=lambda: os.sched_setaffinity(0, CORES))
    peak = [0]

    def watch():
        while p.poll() is None:
            peak[0] = max(peak[0], rss(p.pid))
            time.sleep(0.02)

    w = threading.Thread(target=watch)
    w.start()
    out, err = p.communicate()
    w.join()
    if p.returncode:
        sys.exit(f"{name} {args}: {out[-500:]}{err[-500:]}")
    return time.monotonic() - t, peak[0] / 1024, out, err


def cli(label, *args):
    s, mb, out, _ = run("stockrank", *args)
    print(f"{label}: {s:.2f}秒 ピーク{mb:.0f}MB", flush=True)
    return json.loads(out.splitlines()[-1])


if not (W / "data/stockrank").exists():
    cli("人工データ生成", "synthetic", "--output", str(W / "csv"), "--last", str(LAST), "--days", "340", "--codes", CODES)
    # 今日までを休場にして、いつ測っても締切前の版が作られるようにする。
    cal = W / "csv/calendar.csv"
    rows = [l.split(",") for l in cal.read_text().splitlines()]
    cal.write_text("".join(f"{d},{0 if str(LAST) < d <= str(TODAY) else h}\n" for d, h in rows))
    cli("設定", "settings", "--set", '{"minimum":0,"fee_bp":0}')
    cli("初回取込（別計測）", "import", "--dir", str(W / "csv"))
for i in range(3):
    # 条件を変えて、保存済み結果の再利用でなく毎回計算させる。
    cli("設定", "settings", "--set", json.dumps({"fee_bp": 0, "risk": round(0.1 + time.time() % 1000 / 1e4 + i / 1e3, 6)}))
    r = cli(f"日次計算 {i + 1}回目", "daily")
    if r["result"]["status"] == "late":
        sys.exit("締切後の版になったため、一覧を測れません")
    print("  ", {k: r["result"].get(k) for k in ("status", "day", "candidates")})
s, mb, _, err = run("stockrank-gui", "--capture", str(W), "--measure")
lines = [l.split("list_ms ")[-1] for l in err.splitlines() if "list_ms" in l]
print("一覧表示（件数 ミリ秒）:", lines, f"ピーク{mb:.0f}MB")
