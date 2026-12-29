#!/usr/bin/env python3
"""配布する3実行ファイルに含まれるRustクレートのライセンス一覧を作る。

使い方: python3 packaging/licenses.py 一覧.md [全文.txt]
"""
import json, os, pathlib, subprocess, sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
m = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--locked", "--offline", "--format-version", "1", "--filter-platform", "x86_64-unknown-linux-gnu"], cwd=ROOT))
pk = {p["id"]: p for p in m["packages"]}
nodes = {n["id"]: n for n in m["resolve"]["nodes"]}
todo = [i for i in m["workspace_members"]]
seen = set()
while todo:
    i = todo.pop()
    if i in seen:
        continue
    seen.add(i)
    # 開発用・ビルド用だけの依存は配布物に入らない。
    todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
libs = sorted((pk[i] for i in seen if pk[i]["source"]), key=lambda p: (p["name"], p["version"]))
out = ["# 第三者ライセンス一覧", "", "`packaging/licenses.py` で生成。実行ファイルへ静的に組み込まれるRustクレート。", "",
       "| クレート | 版 | ライセンス | 配布元 |", "|---|---|---|---|"]
out += [f"| {p['name']} | {p['version']} | {(p['license'] or '同梱ファイルを参照').replace('|', '/')} | {p['repository'] or '—'} |" for p in libs]
out += ["", "SQLite本体はパブリックドメイン（libsqlite3-sysに同梱）。", "",
        "Qt 6（LGPL-3.0ほか）は動的に利用し、このパッケージには含めない。Debianの各パッケージの `/usr/share/doc/` を参照。"]
pathlib.Path(sys.argv[1]).write_text("\n".join(out) + "\n")
if len(sys.argv) > 2:
    texts = {}
    for p in libs:
        for f in sorted(pathlib.Path(p["manifest_path"]).parent.iterdir()):
            if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")):
                texts.setdefault(f.read_text(errors="replace").strip(), []).append(f"{p['name']} {p['version']}")
    with open(sys.argv[2], "w") as w:
        for t, names in texts.items():
            w.write("=" * 78 + "\n" + ", ".join(sorted(set(names))) + "\n" + "-" * 78 + "\n" + t + "\n\n")
missing = [p["name"] for p in libs if not p["license"]]
print(f"{len(libs)}件", "ライセンス欄なし:" if missing else "", *missing)
