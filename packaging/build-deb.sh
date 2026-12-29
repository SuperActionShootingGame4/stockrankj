#!/bin/sh
# Debian 13用のdebを dist/ に作る。必要: Rust（rust-toolchainの版）、g++、qt6-base-dev、qt6-declarative-dev、dpkg-dev
# 作業フォルダは消さずに残す。
set -eu
cd "$(dirname "$0")/.."
umask 022
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version *= *"\(.*\)"/\1/p' Cargo.toml)
arch=$(dpkg --print-architecture)
cargo build --release --locked -p stockrank -p stockrank-mcp -p stockrank-gui
stage=$PWD/dist/stage-$(date +%Y%m%d-%H%M%S)
r=$stage/debian/stockrank
doc=$r/usr/share/doc/stockrank
mkdir -p "$r/DEBIAN" "$doc/examples" "$doc/clients"
for b in stockrank stockrank-mcp stockrank-gui; do
    install -Dm755 "target/release/$b" "$r/usr/bin/$b"
    strip --strip-unneeded "$r/usr/bin/$b"
done
install -Dm644 -t "$r/usr/lib/systemd/user" packaging/systemd/*
install -Dm644 -t "$r/usr/share/applications" packaging/stockrank.desktop
install -Dm644 -t "$r/usr/share/icons/hicolor/scalable/apps" packaging/stockrank.svg
install -m644 docs/操作手順.md docs/試験判定表.md "$doc/"
install -m644 stockrank-if/clients/* "$doc/clients/"
install -m644 stockrank-if/examples/* "$doc/examples/"
python3 packaging/licenses.py "$doc/第三者ライセンス一覧.md" "$doc/第三者ライセンス全文.txt"
gzip -9n "$doc/第三者ライセンス全文.txt"
cat > "$doc/copyright" <<T
Stock Rank: 個人利用のソフトウェア。
組み込んだ第三者のソフトウェアは「第三者ライセンス一覧.md」と「第三者ライセンス全文.txt.gz」を参照。
Qt 6 は動的に利用し、このパッケージには含まない。
T
printf 'Source: stockrank\n\nPackage: stockrank\nArchitecture: any\n' > "$stage/debian/control"
libs=$(cd "$stage" && dpkg-shlibdeps -O debian/stockrank/usr/bin/* | sed 's/^shlibs:Depends=//')
qml="qml6-module-qtqml, qml6-module-qtqml-models, qml6-module-qtqml-workerscript, qml6-module-qtquick, qml6-module-qtquick-window, qml6-module-qtquick-controls, qml6-module-qtquick-templates, qml6-module-qtquick-layouts, qml6-module-qtquick-dialogs, qml6-module-qt-labs-folderlistmodel, qml6-module-qtcore"
cat > "$r/DEBIAN/control" <<T
Package: stockrank
Version: $version
Architecture: $arch
Maintainer: Stock Rank <noreply@localhost>
Installed-Size: $(du -sk "$r/usr" | cut -f1)
Depends: $libs, $qml, fonts-noto-cjk | fonts-japanese-gothic, tzdata, xdg-utils
Recommends: qt6-wayland, systemd
Section: misc
Priority: optional
Description: 日本株の買い候補ランキング（個人用）
 日足から5営業日後の終値を予測し、買い候補を順位付けする。画面、コマンド、
 Codex CLIとClaude Codeへ接続するローカルMCPサーバーを含む。売買は行わない。
 定時実行は画面またはコマンドで利用者が有効にする。
T
dpkg-deb --root-owner-group --build "$r" "dist/stockrank_${version}_${arch}.deb"
echo "作業フォルダ: $stage"
