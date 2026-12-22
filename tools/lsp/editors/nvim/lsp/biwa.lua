-- biwa-lsp の設定 (Neovim 0.11 以上の `vim.lsp.config` / `vim.lsp.enable`)。
-- サーバは、このプラグインの `bin/biwa-lsp` (`build.sh` が置く) があればそれを、無ければ PATH の `biwa-lsp` を使う。
-- `vim.lsp.config("biwa", { cmd = { "/path/to/biwa-lsp" } })` で上書きできる。

local function server_path()
  local here = debug.getinfo(1, "S").source:sub(2)
  local root = vim.fs.dirname(vim.fs.dirname(here))
  local name = vim.fn.has("win32") == 1 and "biwa-lsp.exe" or "biwa-lsp"
  local bundled = vim.fs.joinpath(root, "bin", name)
  if vim.fn.executable(bundled) == 1 then
    return bundled
  end
  return name
end

return {
  cmd = { server_path() },
  filetypes = { "biwa" },
  -- パッケージ (biwa-package.json のあるディレクトリ) ごとに 1 つのサーバを動かす。
  root_markers = { "biwa-package.json", ".git" },
}
