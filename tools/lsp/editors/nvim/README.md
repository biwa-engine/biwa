# Biwa Language Server (Neovim)

Neovim 0.11 以上で biwa-lsp を使うためのプラグイン。`.biwa` を `biwa` の filetype にし、
biwa-lsp を起動して診断 (構文・名前解決・型) と semantic token による色付けを出す。

Vim の syntax ファイル (`syntax/biwa.vim`) も入っているので、サーバがつながる前から色が付く。
syntax ファイルと filetype の設定は Vim (8 以上) でもそのまま使える ([Vim で使う](#vim-で使う))。

## 入れ方

どの方法でも、先に `build.sh` で biwa-lsp をビルドしてプラグインの `bin/` に置く
(Rust のツールチェインが要る。biwa-lsp を更新したら実行し直す)。

```sh
~/biwa/tools/lsp/editors/nvim/build.sh
```

`~/biwa` は biwa リポジトリを clone した場所に読み替える。

### lazy.nvim

```lua
{
  dir = "~/biwa/tools/lsp/editors/nvim",
  name = "biwa.nvim",
  build = "./build.sh",
  lazy = false,
}
```

`build = "./build.sh"` があるので、`:Lazy build biwa.nvim` でもビルドし直せる。

### Neovim のパッケージ (プラグインマネージャ無し)

```sh
mkdir -p ~/.local/share/nvim/site/pack/biwa/start
ln -s ~/biwa/tools/lsp/editors/nvim ~/.local/share/nvim/site/pack/biwa/start/biwa
```

### 確かめる

`.biwa` のファイルを開いて `:checkhealth vim.lsp` を実行し、`biwa` が attach していることを見る。
サーバのログは `:lua vim.cmd.edit(vim.lsp.log.get_filename())` で見られる。

### Vim で使う

Vim では LSP の設定 (`lsp/`・`plugin/` の Lua) は読まれず、filetype と syntax ファイルだけが効く。
`build.sh` は要らない。

```sh
mkdir -p ~/.vim/pack/biwa/start
ln -s ~/biwa/tools/lsp/editors/nvim ~/.vim/pack/biwa/start/biwa
```

`~/.vimrc` に `filetype plugin on` と `syntax on` が要る。

## 設定

何もしなければ、読み込んだときに `vim.lsp.enable("biwa")` する。変えたいところだけ、自分の設定で上書きする。

```lua
-- 別の場所の biwa-lsp を使う (既定はプラグインの bin/biwa-lsp、無ければ PATH の biwa-lsp)。
vim.lsp.config("biwa", { cmd = { "/path/to/biwa-lsp" } })

-- 自動で有効にしない (プラグインを読み込む前に設定し、自分で vim.lsp.enable("biwa") する)。
vim.g.biwa_lsp_autoenable = false
```

biwa-lsp 独自の semantic token の色は、次のグループで変えられる
(既定はそれぞれ `Normal`・`@keyword`・`@tag` へのリンク)。

```lua
vim.api.nvim_set_hl(0, "@lsp.type.novelText.biwa", { link = "String" })    -- scene の地の文
vim.api.nvim_set_hl(0, "@lsp.type.novelCommand.biwa", { link = "Special" }) -- `#`・`$`・`>>`
vim.api.nvim_set_hl(0, "@lsp.type.novelCharacter.biwa", { link = "Title" }) -- `@` 行
```

## 制約

- 名前解決と型の診断には、依存パッケージ (std など) がビルド済みであることが要る
  (`<パッケージ>/.biwa_build/deps/<名前>/.biwa_build/wasm/<名前>.biwameta`)。
  一度 `biwa build` (または `biwa dev`) を実行しておく。
- `syntax/biwa.vim` は正規表現による近似である。サーバがつながると、semantic token の色が上に重なる。
  - `scene` と `{{` が別の行にある scene の本文は、native の本体として塗られる。
  - `#select { .. }` の腕の行は「`=> {` で終わる行」として見分ける。
- 開いていない他のファイルは、保存されている内容で解析する。
