# Stock Rank MCP ｜ I/F 1.1

Stock Rank本体とAIクライアントをつなぐローカルMCPサーバーです。本体（`cli/`・`gui/`・`crates/`）が公開した依頼を読み、提案を受け付けます。採用と順位の確定は本体で利用者が行います。

## 1. 構成

| 場所 | 内容 |
|---|---|
| `src/`、`Cargo.toml` | Rustのサーバー。検査と試算は `crates/ai_contract`、受付は `crates/exchange` を使う |
| `spec/tools.json` | tools/listで返す4ツールの定義。別途、公開入力と提案のJSON Schemaを収録 |
| `clients/` | CodexのTOML、Claude CodeのJSON、接続試験と実際の調査用の指示文 |
| `examples/` | 架空の一次予測と補正案。example.invalidは試験用で実在資料へのリンクではありません |
| `tests/` | Python SDKによる契約試験、メモリ上のテスト用サーバー。実運用には使用しません |

## 2. Rust環境での検証

Debian 13の通常ユーザーで展開し、Rust stableの新しいツールチェーン、Cargo、Cコンパイラとリンカーが使える環境で展開先に移動します。初回のみcrateの取得が必要です。Cargo.lockはワークスペースの最上位にあります。

```bash
cargo test -p stockrank-mcp --locked
cargo build --release --locked -p stockrank-mcp   # ../target/release/ に出力
```

Pythonは以下の任意の試験だけで使います。Python 3.11以降とvenvを用意し、1回目はテスト用サーバー、2回目はRustの実バイナリに対して同じ検査を実行します。

```bash
python3 -m venv .venv
.venv/bin/python -m pip install -r tests/requirements.txt
.venv/bin/python tests/check_contract.py
.venv/bin/python tests/check_contract.py "$PWD/../target/release/stockrank-mcp"
```

各試験はcodex用・claude用の2回、各26呼び出しで構成します。1回目はメモリ内で提案を保持し、2回目は `../.work/test/` の作業領域（自動では消さない）で受付ファイルを検査します。この2つの名前は起動時のクライアント区分で、実際の製品を起動する試験は次節です。

## 3. 実クライアントへの登録

ビルド成功後にバイナリを固定のパスに置き、登録対象のクライアント側でアカウントにログインします。以下はデモ専用です。利用中の同名設定がある場合は既存設定を確認し、別名に変更してください。TOMLやJSONで設定する場合はコマンドとの二重登録を避け、サンプル内の実行ファイルとデータのパスを実際の絶対パスに直して必要な項目だけを統合します。

```bash
install -d -m 700 "$HOME/.local/bin" "$HOME/.local/share/stockrank/demo" "$HOME/stockrank-analysis"
install -m 755 ../target/release/stockrank-mcp "$HOME/.local/bin/stockrank-mcp"
cd "$HOME/stockrank-analysis"
```

### Codex CLI

```bash
codex mcp add stockrank -- "$HOME/.local/bin/stockrank-mcp" --client codex --demo-dir "$HOME/.local/share/stockrank/demo"
codex mcp get stockrank
```

この方法ではユーザー設定に登録されます。分析プロジェクトだけに限定したい場合は、信頼済みのプロジェクトの `.codex/config.toml` に `clients/codex.toml` の内容を統合します。検索を使う運用では、組織の設定に従い `codex --search` でライブ検索を有効にします。

### Claude Code

```bash
claude mcp add --transport stdio --scope local stockrank -- "$HOME/.local/bin/stockrank-mcp" --client claude --demo-dir "$HOME/.local/share/stockrank/demo"
claude mcp get stockrank
```

この方法では作業プロジェクトのローカル設定に登録されます。プロジェクト設定ファイルを使う場合は `clients/claude.json` を `.mcp.json` の例として利用できます。調査時はWebSearchを使用できるか確認してください。

### 接続確認

新しいセッションで `clients/demo-prompt.md` の内容を依頼します。ツール一覧で4操作が見えること、3銘柄の試算ができること、状態がqueuedになること、Codex・Claudeそれぞれの受付IDが異なることを確認します。再試験で以前と異なる案を送信する場合は別の空のデモディレクトリを指定してください。

デモは内蔵の架空入力を使い、現在時刻の受付制限だけを外します。出典の時刻検査は有効です。デモの受付先は指定ディレクトリ内の `demo-queue/` です。デモは実際の株価予測や運用結果を一切変更しません。

## 4. 実運用での接続

`stockrank diagnose` か画面の「接続を診断」が、実際のパス入りの登録コマンドを表示します。実運用の登録ではデモと別の保存先を指定し、引数の `--demo-dir` を `--exchange-dir` に変更します。実運用の例は以下のとおりです。

```text
stockrank-mcp --client codex --exchange-dir /absolute/local/exchange
stockrank-mcp --client claude --exchange-dir /absolute/local/exchange
```

- `exchange/context.json` を本体が現在の依頼として発行します。公開前に本体で内容を検査し、modeはliveとします。デモファイルを実運用の依頼に改変しないでください。
- `exchange/pending/` に提案を受け付けます。受付ファイルのフィールドはclient、mode、receipt_id、received_at、reviewです。受付IDはrun_id、snapshot_id、clientをピリオドで連結したものです。受領時刻はアダプター側の時計で記録します。
- 通信はローカルの標準入出力のみです。MCPプロトコルは2025-11-25または2025-06-18を想定。最大フレームは改行込み512KiB、1回最大30銘柄。登録コマンドは自動で生成AIを起動・課金するものではありません。
- 各クライアントに必要な操作だけを許可し、提案提出時は内容を確認してください。MCPだけでは同じOSアカウントのシェル操作は防げません。実運用は非公開のローカル保存先と最小限の権限で行ってください。
- 旧版の応答、ファイルの差し替え、重複、締切は本体が回収時と確定時に再検査します。
