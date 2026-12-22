" Vim syntax file
" Language:    Biwa
" Filenames:   *.biwa
"
" biwa-lsp を使わない (Vim や、サーバがまだつながっていない Neovim) ときの色付け。
" Neovim では biwa-lsp の semantic token がこの上に重なる。
"
" 字句の規則は tools/lsp/crates/biwa_lsp_lexer (docs/lexical.md, docs/content-api.md) に合わせる。
" - `scene ... {{` から行頭の `}}` までは scene の本文 (地の文・`@` 行・`#` コマンド行・`$` 埋め込み式・`>>`)。
" - それ以外の `{{ ... }}` は native の本体 (中身はそのまま)。
" - `#` コマンド行は `(`/`[`/`,`/`.`/`::` で終わると次の行へ続く。
" 正規表現で読むので近似である。とくに `scene` と `{{` が別の行にあると、native の本体として塗る。

if exists("b:current_syntax")
  finish
endif

let s:cpo_save = &cpo
set cpo&vim

syn case match
syn sync minlines=200

" ── コード ─────────────────────────────────────────────────────────────────

syn keyword biwaConditional if else match
syn keyword biwaRepeat      while for in break continue
syn keyword biwaStatement   return endscene
syn keyword biwaKeyword     let import as dyn package super mod select
syn keyword biwaStorage     pub
syn keyword biwaStructure   fn scene nextgroup=biwaFuncName skipwhite
syn keyword biwaStructure   struct enum type trait nextgroup=biwaTypeDecl skipwhite
syn keyword biwaStructure   impl
syn keyword biwaSelf        self
syn keyword biwaBuiltinType Int Uint Float Bool Self
syn keyword biwaBoolean     TRUE FALSE
syn keyword biwaConstant    NONE
syn match   biwaUnderscore  "\<_\>"

syn match   biwaFuncName    "\h\w*" contained
syn match   biwaTypeDecl    "\h\w*" contained
syn match   biwaFuncCall    "\<\h\w*\ze\s*("
syn match   biwaTypeName    "\<\u\w*\>"

syn match   biwaNumber      "\<0x\x\+\>"
syn match   biwaNumber      "\<0b[01]\+\>"
syn match   biwaNumber      "\<\d\+u\=\>"
syn match   biwaFloat       "\<\d\+\.\d\+\>"

syn region  biwaString      start=+"+ skip=+\\\\\|\\"+ end=+"+ end=+$+ contains=biwaEscape
syn match   biwaEscape      +\\.+ contained

syn match   biwaOperator    "-->\|->\|=>\|::\|\.\.\.\|[-+*/%=!<>&|^]=\=\|<<=\=\|>>=\=\|&&\|||"

syn match   biwaComment     "//.*$" contains=biwaTodo,@Spell
syn keyword biwaTodo        TODO FIXME XXX NOTE contained

" `[[name]]` / `[[name = 値]]` / `[[name(key = 値, ..)]]`
syn region  biwaAttribute   matchgroup=biwaAttrDelim start="\[\[" end="\]\]" contains=biwaAttrName,biwaString,biwaNumber,biwaFloat,biwaBoolean,biwaOperator
syn match   biwaAttrName    "\h\w*" contained

syn cluster biwaCode contains=biwaConditional,biwaRepeat,biwaStatement,biwaKeyword,biwaStorage,biwaStructure,biwaSelf,biwaBuiltinType,biwaBoolean,biwaConstant,biwaUnderscore,biwaFuncCall,biwaTypeName,biwaNumber,biwaFloat,biwaString,biwaOperator,biwaComment,biwaAttribute,biwaParen,biwaBracket

" 括弧の中は改行をまたいでコードが続く (scene の `#` 行の継続にも使う)。
syn region  biwaParen       matchgroup=biwaDelimiter start="(" end=")" contains=@biwaCode,biwaBrace contained transparent
syn region  biwaBracket     matchgroup=biwaDelimiter start="\[" end="\]" contains=@biwaCode,biwaBrace contained transparent
syn region  biwaBrace       start="{" end="}" contains=@biwaCode,biwaBrace contained transparent

" ── native の本体 `{{ ... }}` ──────────────────────────────────────────────

syn region  biwaNative      matchgroup=biwaNativeDelim start="{{" end="}}" contains=NONE fold

" ── scene の本文 ───────────────────────────────────────────────────────────

" `scene` が同じ行の前にある `{{` から、行頭の `}}` まで。
syn region  biwaScene       matchgroup=biwaSceneDelim start="\%(\<scene\>.*\)\@<={{" end="^\s*}}" contains=@biwaNovel fold

syn cluster biwaNovel contains=biwaNovelComment,biwaNovelCharacter,biwaNovelCommand,biwaNovelSelectArm,biwaNovelClose,biwaNovelEscape,biwaNovelEmbed,biwaNovelWait

syn match   biwaNovelComment   "//.*$" contained contains=biwaTodo,@Spell
" `@` 行 (キャラクター)。`@` の後ろも地の文。
syn match   biwaNovelCharacter "^\s*\zs@\S*" contained
" `#` コマンド行。中身はコードで、`(`/`[` は閉じるまで、`,`/`.`/`::` で終われば次の行へ続く。
syn region  biwaNovelCommand   matchgroup=biwaNovelHash start="^\s*\zs#" skip="\%([,.]\|::\)\s*\%(//.*\)\=$" end="$" contains=@biwaCode contained
" `#select { .. }` の腕の行 (`<式> => {`。`#` を付けない)。
syn match   biwaNovelSelectArm "^\s*\zs[^@#/ \t].\{-}=>\s*{\s*$" contains=@biwaCode contained
" `#if .. {` などのブロックを閉じる単独の `}`。
syn match   biwaNovelClose     "^\s*\zs}\%(\s*else\>.*\)\=\s*$" contains=biwaConditional contained
" `\$` は `$` そのもの。
syn match   biwaNovelEscape    "\\\$" contained
" 埋め込み式 `$(式)` と `$名前(..)`・`.メソッド(..)` の連鎖。
syn match   biwaNovelEmbed     "\$\%(\h\w*\)\=\ze(" contains=biwaNovelDollar nextgroup=biwaNovelEmbedArgs contained
syn match   biwaNovelDollar    "\$" contained
syn region  biwaNovelEmbedArgs matchgroup=biwaDelimiter start="(" end=")" contains=@biwaCode nextgroup=biwaNovelEmbedChain contained
syn match   biwaNovelEmbedChain "\.\h\w*\ze(" nextgroup=biwaNovelEmbedArgs contained
" 行末の `>>` (クリックを待つ)。
syn match   biwaNovelWait      ">>\ze\s*$" contained

" ── 色 ─────────────────────────────────────────────────────────────────────

hi def link biwaConditional    Conditional
hi def link biwaRepeat         Repeat
hi def link biwaStatement      Statement
hi def link biwaKeyword        Keyword
hi def link biwaStorage        StorageClass
hi def link biwaStructure      Structure
hi def link biwaSelf           Identifier
hi def link biwaBuiltinType    Type
hi def link biwaTypeName       Type
hi def link biwaBoolean        Boolean
hi def link biwaConstant       Constant
hi def link biwaUnderscore     Special
hi def link biwaFuncName       Function
hi def link biwaTypeDecl       Type
hi def link biwaFuncCall       Function
hi def link biwaNumber         Number
hi def link biwaFloat          Float
hi def link biwaString         String
hi def link biwaEscape         SpecialChar
hi def link biwaOperator       Operator
hi def link biwaDelimiter      Delimiter
hi def link biwaComment        Comment
hi def link biwaTodo           Todo
hi def link biwaAttrDelim      PreProc
hi def link biwaAttrName       PreProc
hi def link biwaNativeDelim    Special
hi def link biwaNative         PreProc
hi def link biwaSceneDelim     Special
hi def link biwaNovelComment   Comment
hi def link biwaNovelCharacter Tag
hi def link biwaNovelHash      Keyword
hi def link biwaNovelEscape    SpecialChar
hi def link biwaNovelDollar    Special
hi def link biwaNovelEmbed     Function
hi def link biwaNovelEmbedChain Function
hi def link biwaNovelWait      Keyword

let b:current_syntax = "biwa"

let &cpo = s:cpo_save
unlet s:cpo_save
