" Biwa のファイルの設定 (Vim と Neovim の両方で読まれる)。
if exists("b:did_ftplugin")
  finish
endif
let b:did_ftplugin = 1

setlocal commentstring=//\ %s
setlocal comments=://

let b:undo_ftplugin = "setlocal commentstring< comments<"
