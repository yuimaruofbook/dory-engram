# Dory

**ローカルで動く、超軽量のデスクトップ AI エージェント**（Windows）。
A tiny local AI agent for Windows: a 5 MB Rust app with a TypeScript UI, running NVIDIA Nemotron Labs Dory2.0 4B on your own GPU.

![Dory の画面](docs/screenshot.png)

- **軽い**: 本体は約 5 MB の exe。待機中のメモリは本体 約 4 MB と画面（WebView2）約 160 MB。モデルは使わないと終了し、RAM と VRAM を返します。
- **ファイルを扱える**: 作業フォルダの中で、読み取り・検索・作成・編集・移動・削除。変更前に差分を見て許可できます。
- **外に出さない**: 推論はすべて PC 内。通信ポートも開きません（Web を開くツールを使ったときだけ、そのページに接続します）。
- **事実を正確に**: 登録した質問には、疎なメモリ [Engramer](https://github.com/Summer110622/Engramer) で決まった回答を返します。
- **拡張できる**: スキルと MCP サーバーを画面から管理できます。

> 4B の小さなモデルです。間違えることも、していない作業を「した」と言うこともあります。検査して差し戻す仕組みはありますが、大事な変更は差分で確かめてください。

## 必要なもの

- Windows 10 / 11（WebView2 は標準で入っています）
- NVIDIA GPU（空き VRAM 5 GB 以上）と [CUDA Toolkit 13](https://developer.nvidia.com/cuda-downloads)
- ビルドする場合: Visual Studio Build Tools（C++）、CMake、Ninja、[Rust](https://rustup.rs)、[Bun](https://bun.sh)、Python 3.10+
- 任意: [Obscura](https://github.com/h4ckf0r0day/obscura)（Web を開くツール。PATH に置く）、Python（デザイン検索と `.py` の構文チェック）

## セットアップ

### 1. 推論エンジン

公式の llama.cpp には Dory2 の実装がないため、対応フォークを使います。「x64 Native Tools Command Prompt for VS」で:

```bat
git clone --branch nemotron-academia https://github.com/shan18/llama.cpp.git C:\src\llama.cpp-dory
cd /d C:\src\llama.cpp-dory
git checkout c7a2009584dce855eb7dece379010e89f1ceb521
cmake -S . -B build -G Ninja -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=ON -DGGML_CUDA=ON -DGGML_CUDA_GRAPHS=ON -DCMAKE_CUDA_ARCHITECTURES=120 -DGGML_NATIVE=OFF -DLLAMA_BUILD_SERVER=OFF -DLLAMA_BUILD_TESTS=OFF -DLLAMA_BUILD_EXAMPLES=OFF -DLLAMA_BUILD_TOOLS=OFF -DLLAMA_BUILD_APP=OFF -DLLAMA_BUILD_UI=OFF -DLLAMA_USE_PREBUILT_UI=OFF -DLLAMA_OPENSSL=OFF
cmake --build build --target llama --parallel
```

`CMAKE_CUDA_ARCHITECTURES=120` は RTX 50 系用です。40 系は `89`、30 系は `86` に変えてください（動作を確認したのは RTX 5060 Ti だけです）。
続けて、このリポジトリのフォルダで `bin/` を作ります。

```powershell
powershell -ExecutionPolicy Bypass -File tools\build_native.ps1 -LlamaDir C:\src\llama.cpp-dory
```

### 2. モデル

[NVIDIA-Nemotron-Labs-Dory2.0-4B-GGUF](https://huggingface.co/nvidia/NVIDIA-Nemotron-Labs-Dory2.0-4B-GGUF) の BF16 版（8.24 GB）を取得し、Q8_0（4.39 GB）に変換して `models/` に置きます。

```powershell
python -m pip install -e .
mkdir models
python tools\quantize.py C:\Downloads\NVIDIA-Nemotron-Labs-Dory2.0-4B-BF16.gguf models\Dory2.0-4B-Q8_0.gguf
```

別の場所に置いたときは、アプリの「設定」で選びます。変換後の BF16 は削除できます。

### 3. アプリ

```powershell
powershell -ExecutionPolicy Bypass -File tools\build_app.ps1
powershell -ExecutionPolicy Bypass -File tools\install_shortcut.ps1   # 任意: スタートメニューに登録
```

できた **`Dory.exe`** をダブルクリックします。`bin/`、`skills/`、`AGENT.md`、`mcp.json`、`facts/` を使うので、exe だけを別の場所へ移さないでください。

## 使い方

入力欄の下で作業フォルダを選び、依頼を書きます。セッションごとにフォルダを持ち、別のセッションを開いても処理は続きます（応答の生成は 1 つずつ順番です）。

| 操作 | キー |
|---|---|
| コマンドパレット / ショートカット一覧 / 設定 | Ctrl+K / Ctrl+/ / Ctrl+, |
| 新しいセッション / 前後のセッション | Ctrl+N / Ctrl+↑↓ |
| 権限モード（変更前に確認 → 編集を自動許可 → 計画のみ） | Ctrl+Shift+M |
| 許可 / 拒否 / 停止 | Ctrl+Enter / Ctrl+Backspace / Esc |
| 変更の差分 / ファイルとプレビュー | Ctrl+Shift+D / Ctrl+Shift+E |
| ファイルを指定 / コマンドとスキル | `@` / `/` |

左下から開ける画面:

- **スキル**: 依頼が条件に合うと、上から順に見て最初の 1 件だけを使います。並べ替え、オン・オフ、条件の編集、追加と削除ができます。`/スキル名` で始めると指定、「続けて」で始めると直前のスキルを引き継ぎます。
- **MCP サーバー**: 接続状態と、ツールごとの扱い（毎回確認・確認しない・使わない）。形式は Claude Desktop と同じ `mcpServers`（stdio のみ）です。
- **指示と事実**: 毎回渡す指示（`AGENT.md`）と、決まった回答を返す質問（`質問 ||| 回答`）。質問は、全角・大小・空白・末尾の句読点を揃えたうえでの完全一致です。
- **設定**: モデル、文脈の長さ、メモリを返すまでの時間、テーマ。

### 安全のための仕組み

- ファイルツールは作業フォルダの外に触れません（`..`、リンク、ネットワークパス、予約名を拒否）。
- 書き込み・編集・作成・移動・削除と、許可していない MCP ツールは「許可／拒否」を聞きます。「編集を自動許可」でも、削除と MCP は確認します。
- 削除したもの、上書き・編集前の版は Windows のごみ箱に入ります。
- 1 回の依頼でツールは 15 回まで。同じ呼び出しの繰り返し、途中で切れた呼び出し、`.py` / `.json` の構文エラー、していない変更の報告、URL を開かない回答はモデルに差し戻します。
- 文脈の 80% に達すると、古い会話を要約に置き換えます。直近の約 25% と、画面・ファイルの全文は残ります。
- 履歴と設定は `%LOCALAPPDATA%\dory-engram` に、暗号化せずに保存します。

資料（テキスト、PDF、.docx、50 MB まで）は「＋」かドラッグ＆ドロップで追加します。スキャン画像の PDF、Excel、画像は読めません。

## 開発

```powershell
cd app; cargo test                       # アプリ（GPU 不要。Python が必要）
python -m pytest tests -q                # Python 版
powershell -ExecutionPolicy Bypass -File tools\package.ps1   # 配布用 dist\Dory.zip
```

| 場所 | 内容 |
|---|---|
| `app/src/` | `main.rs`（ウィンドウ）、`app.rs`（セッション）、`agent.rs`（ツールループ、承認、圧縮）、`engine.rs`（推論の子プロセス）、`memory.rs`（Engramer の移植）、`tools.rs`、`mcp.rs`、`skills.rs`、`settings.rs` |
| `app/ui/` | 画面（TypeScript、依存パッケージなし） |
| `native/` | llama.cpp を呼ぶ小さな C++ DLL |
| `src/dory_engram/` | 元になった Python 版の CLI: `python -m dory_engram "質問"` |
| `skills/`、`AGENT.md`、`mcp.json`、`facts/` | 画面から編集できる設定 |

ビルド先を変えるときは `app/.cargo/config.toml`（Git の対象外）に `[build] target-dir` を書きます。

## ライセンス

MIT（[LICENSE](LICENSE)）。同梱・移植した部分の出典は [THIRD_PARTY.md](THIRD_PARTY.md) にあります。モデルには NVIDIA のライセンスが適用されます。
