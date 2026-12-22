-- Biwa 言語のサポート (biwa-lsp)。
if vim.g.loaded_biwa then
  return
end
vim.g.loaded_biwa = true

if vim.fn.has("nvim-0.11") == 0 then
  vim.notify("biwa: Neovim 0.11 or later is required", vim.log.levels.WARN)
  return
end

-- biwa-lsp 独自の semantic token の種類の色。`default = true` なので、colorscheme や利用者の設定が優先される。
local links = {
  ["@lsp.type.novelText.biwa"] = "Normal",
  ["@lsp.type.novelCommand.biwa"] = "@keyword",
  ["@lsp.type.novelCharacter.biwa"] = "@tag",
}
local function set_links()
  for group, target in pairs(links) do
    vim.api.nvim_set_hl(0, group, { link = target, default = true })
  end
end
set_links()
vim.api.nvim_create_autocmd("ColorScheme", { callback = set_links })

-- 自動で有効にしない場合は、読み込む前に `vim.g.biwa_lsp_autoenable = false` にして、
-- 自分で `vim.lsp.enable("biwa")` を呼ぶ。
if vim.g.biwa_lsp_autoenable ~= false then
  vim.lsp.enable("biwa")
end
