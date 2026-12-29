# 進捗記録

仕様: `JapanStockRank_Spec_v1.2.md`（1.2 改訂1）。試験ごとの結果は `docs/試験判定表.md`。

| 段階 | 状態 | 主な場所 |
|---|---|---|
| 1 土台 | 完了 | `crates/domain`、`crates/store` |
| 2 市場データ | 完了（実APIは未接続） | `crates/market_data` |
| 3 一次予測 | 完了 | `crates/forecast`、`crates/engine` |
| 4 画面 U01〜U04 | 完了 | `gui/` |
| 5 MCP | 完了（実製品での接続は未実施） | `stockrank-if/`、`crates/ai_contract`、`crates/exchange` |
| 6 承認・補助連携 U05〜U09 | 完了 | `crates/engine`、`gui/qml/AiPage.qml` ほか |
| 7 配布 | debの生成まで完了（空の環境への導入は未実施） | `packaging/`、`docs/` |

## 残る作業（利用者の環境・契約が必要）

1. T34: Codex CLIは利用枠切れ。補充後にCodexとClaude Codeを対話で実行する（`docs/操作手順.md` 8章）
2. T01・T35: 空のDebian 13へdebを導入し、削除後のデータ保持を確認する
3. T46: タイマーを有効にし、実際の起動を確認する
4. J-Quantsの実契約での取得
5. T13: バックアップが8世代目になった日に、最古の1つが消えることを確認する

## 再開と確認

```sh
export CARGO_HOME=$PWD/.cargo-home      # この作業場所の中だけで完結させる場合
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --release --locked -p stockrank -p stockrank-mcp -p stockrank-gui
(cd stockrank-if && .venv/bin/python tests/check_contract.py && .venv/bin/python tests/check_contract.py "$PWD/../target/release/stockrank-mcp")
```

画面の一括保存: `stockrank-gui --demo --capture 保存先`。

## 削除候補（利用者の判断待ち）

- `gui/legacy/`: CXX-Qtへ移行する前の接続コード。現在は使っていない
- `.work/`、`dist/stage-*`: 試験と梱包の作業領域。gitの管理外
