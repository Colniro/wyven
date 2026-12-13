# Wyven User Guide

Wyven is a fast, lean code editor for Windows, written in Rust. It looks and feels like VS Code
and keeps the Visual Studio habits that live in your fingers (F5, F9–F12, `Ctrl+.`).

- [Install and update](#install-and-update)
- [First steps](#first-steps)
- [The leader key](#the-leader-key)
- [Editing](#editing)
- [Finding things](#finding-things)
- [Panels and layout](#panels-and-layout)
- [Workspaces with several folders](#workspaces-with-several-folders)
- [Languages](#languages)
- [Git](#git)
- [Terminal](#terminal)
- [Debugging (.NET)](#debugging-net)
- [AI suggestions](#ai-suggestions)
- [Claude Code](#claude-code)
- [Appearance](#appearance)
- [Settings](#settings)
- [Plugins](#plugins)
- [Files Wyven keeps](#files-wyven-keeps)

## Install and update

Run `wyven-setup-<version>.exe`. It installs for your user only (no admin rights) into
`%LOCALAPPDATA%\Programs\Wyven` and can add:

- a Start menu entry and optionally a desktop icon,
- **Open with Wyven** in the Explorer context menu (files, folders, folder background),
- `wyven` on the PATH, so `wyven .` opens the current folder from any terminal,
- opening `.code-workspace` files with Wyven.

Uninstall it from *Settings → Apps*. Your settings in `%APPDATA%\Wyven` stay.

**Updates:** set *Update address* on the settings page (`Alt → ,` → Updates) to the
`update.json` of your Wyven releases (a web address or a folder/network path). Wyven checks at
most once a day, asks before installing, verifies the installer's SHA-256 checksum and restarts
itself. *Help: Check for Updates* (`Ctrl+Q`, `>`) checks right away.

## First steps

```
wyven                       reopens the last project
wyven C:\code\my-app        opens a folder
wyven Program.cs            opens a file (and its folder)
wyven team.code-workspace   opens a workspace with several folders
```

Start options: `--terminal`, `--git`, `--diff`, `--preview`, `--settings`, `--goto=LINE`.

## The leader key

Tap **Alt** on its own, then type letters. A popup shows what comes next, so you never need to
learn the keys by heart. The letters follow the English command names:

| Keys | Meaning |
|---|---|
| `Alt e` / `Alt t` / `Alt s` | Explorer / terminal / search panel |
| `Alt g …` | **g**it: `g` panel, `c` commit all, `s` sync, `b` branch, `n` new branch, `d` diff, `l` blame |
| `Alt d …` | **d**ebug: `d` panel, `r` run, `s` stop, `b` breakpoint, `w` watch, `a` attach |
| `Alt j …` | **j**ump: `d` definition, `r` references, `s` symbol, `l` line |
| `Alt c …` | **c**ode: `r` rename, `f` format, `a` quick actions, `x` refactor, `m`/`v` extract function/variable, `l` fix all, `e` next error |
| `Alt f …` | **f**ile: `n` new, `o` open, `s` save as, `c` close all |
| `Alt p …` | **p**roject: `o` open folder, `r` recent, `a` add folder, `f` open workspace file, `w` save workspace |
| `Alt v …` | **v**iew: `m` minimap, `s` sticky scroll, `i` inlay hints, `l` CodeLens, `c` color theme, `t` light/dark, fold commands |
| `Alt a …` | **a**i: `t` suggestions on/off, `m` model, `k` API key, `c` Claude Code |
| `Alt w r` | reset the panel layout |
| `Alt m` | Markdown preview |
| `Alt ,` | settings |
| `Alt h` | cheat sheet with every shortcut |

## Editing

| Keys | Action |
|---|---|
| `Ctrl+D` | add the next occurrence as another cursor |
| `Alt+Click` / `Esc` | add a cursor / back to one cursor |
| `Alt+↑/↓`, `Alt+Shift+↑/↓` | move / duplicate lines |
| `Ctrl+Shift+L` | delete line |
| `Ctrl+K Ctrl+C` / `Ctrl+K Ctrl+U` / `Ctrl+#` | comment / uncomment / toggle |
| `Ctrl+K Ctrl+D` | format document |
| `Ctrl+M Ctrl+M`, `Ctrl+M Ctrl+L`, `Ctrl+M Ctrl+O` | fold block, fold all, fold to definitions |
| `Ctrl+Space`, `Ctrl+.` , `F2` | completion, quick actions, rename |
| `Alt c o` | organize usings / imports |
| snippet name + `Tab` | insert a snippet; `Tab` / `Shift+Tab` next / previous placeholder, `Esc` done |

**Snippets** work like in Visual Studio: type `prop`, `propfull`, `ctor`, `class`, `foreach`, `try`,
`cw` … in C# (also JavaScript/TypeScript, HTML, CSS and Rust) and press `Tab`, or pick them in the
completion list. Placeholders that appear several times change together. Your own snippets go
into `%APPDATA%\Wyven\snippets\` in VS Code's format ("Preferences: Configure User Snippets").

**Word wrap** (`Alt v w`) continues long lines in the next row at word boundaries, indented like
the line. **Zen mode** (`Alt v z`) shows only the text, fullscreen; `Esc` twice leaves it.
With a split, **drag a tab onto the other half** to move it there. **Split** the editor with `Alt w v` (side by side) or `Alt w h` (stacked): each half has its own
tabs, the same file can be open in both, `Alt w o` switches halves and `Alt w c` closes the split.

Files are saved safely (written to a temporary file first) and keep their line endings. Files
changed by other programs (git, formatters, Claude Code) reload automatically when they have no
unsaved changes.

## Finding things

- `Ctrl+Q` is the central search field: type a file name (fuzzy), `>` for commands, `@` for
  symbols in the file, `:` for a line number.
- `Ctrl+F` / `Ctrl+H`: find / replace in the file (`Alt+C` case, `Alt+W` whole word, `Alt+E` regex).
- `Ctrl+Shift+F` / `Ctrl+Shift+H`: search / replace in all files of the workspace.
- `F12` / `Ctrl+Click`: go to definition; `Ctrl+F12`: implementations; `Shift+F12`: all references.

## Panels and layout

The window is made of rounded cards with a small gap between them; the card with the focus has a
colored edge. The **activity bar** at the left edge holds colored icons for Explorer, Search, Git,
Debug and Terminal (and Settings at the bottom): a click opens the panel next to it, another click
closes it.

Docking works like in Visual Studio: the window is a tree of rows, columns and panes (a pane holds
panels as tabs). **Drag a panel's header** and the panel follows the mouse as a see-through card
while a **docking compass** appears. Over a pane it has five targets: left, top, right and bottom
split the pane, the middle adds the panel as a tab. Over the editor the panel docks next to the
editor; the four targets at the window edges put it along a whole edge. The hovered target shades
where the panel lands. Released anywhere else (or with `Ctrl` held), the panel gets a **window of
its own**: drag its tab strip back over the main window to dock it again, close the window to
close the panel (it comes back where it was docked). Dragging an editor tab splits the editor.
**Drag the gap between panes** to resize them. The layout is remembered; `Alt w r` resets it.

The activity bar shows the panels docked left of the editor above a line and the ones at the
bottom, right or floating below it; moving a panel moves its icon.

Files save by themselves shortly after you stop typing (settings "Auto save" and "Auto save
delay"); `Ctrl+Shift+S` saves all changed files at once.

**Right-click** explorer entries (new file/folder, rename, delete, copy path, reveal in File
Explorer, open in terminal), tabs (close others/to the right/all, split) and text (definition,
references, rename, quick actions, cut/copy/paste). Tabs have a × (middle-click closes too).

In the Explorer: `F2` renames (open tabs follow), `Del` moves to the recycle bin after asking,
`Ctrl+N` / `Ctrl+Shift+N` create a file / folder in the selected folder.

## Workspaces with several folders

`Alt p a` adds another folder to the window; each folder gets its own row in the Explorer, the ×
removes it again. File search, project search, Git, terminal, language servers and Claude Code
work across all folders (Git, terminal and language servers follow the folder of the active
file). Added folders are remembered with the main folder; `Alt p w` saves them as a VS Code
`.code-workspace` file that works in both editors.

## Languages

Syntax highlighting: C#, JavaScript/JSX, TypeScript/TSX (React), HTML, CSS, JSON, Markdown, TOML,
Rust, Python, Java, C, C++, Go, PHP, Shell and YAML, with the outline (go to symbol), folding and
built-in snippets (`rfc`, `useState`, `def`, `main`, `sout`, `iferr` …). In Python and YAML,
`Enter` after a `:` indents.

Emmet in HTML, PHP, Vue/Svelte, JSX/TSX and CSS/SCSS/Less: write an abbreviation and press `Tab`.
`ul>li.item$*3`, `div#app.card>h1{Title}+p`, `a[href=#]`, `(header>nav)+main`, `.box`, `!` (an
HTML document), `lorem20`, `input:email`; in JSX `class` becomes `className`. In JavaScript files
it only expands where an element can stand (after `return (`, `=>`, `&&`, a tag, or at the start
of a line). CSS: `m10-20` → `margin: 10px 20px;`, `w100p`, `fz1.5r`, `df`, `jcc`, `c#333`.
`Tab` then visits the empty places.

Live preview: `▶` on an HTML file (or `Alt r l`) opens it through a small server on 127.0.0.1
that serves the project folder; every save of the page or a file it loads (CSS, JS, images)
reloads the browser. `Alt r x` or "Live Preview: Stop" ends it.

Language servers beyond C# and the web: Pyright or pylsp (Python), rust-analyzer, clangd (C/C++),
gopls (Go), Eclipse JDT LS (Java, also the copy in VS Code's Red Hat Java extension), Intelephense
(PHP), bash-language-server (errors need shellcheck) and yaml-language-server. Wyven finds them on
`PATH` and where installers put them (`~/.cargo/bin`, `~/go/bin`, LLVM, VS Code's clangd, Visual
Studio's clangd). A missing one is reported once when you open a file; `Alt c i` installs it in a
terminal (npm servers into `%APPDATA%\Wyven\servers`, `rustup`, `go install`, `winget` for
LLVM) and it starts by itself when it is there. `Alt c s` restarts the server of the open file.
**Formatting and linters.** `Ctrl+K Ctrl+D` formats with Prettier (when the project has it in
`node_modules` or a Prettier config), Ruff or Black for Python, else with the language server.
`format_on_save = true` (settings page: *Format on save*) formats on `Ctrl+S`. Ruff (Python) and
ESLint (JavaScript/TypeScript projects that have it) check each file when it opens and on every
save, with the text as it is in the editor; their findings show like the language server's
errors (`lint = false` switches them off).

Your own server for any language, or switching one off, goes into `settings.toml`:

```toml
[lsp.toml]
command = "taplo"
args = ["lsp", "stdio"]

[lsp.php]
enabled = false
```
Language servers add errors, completion, hover info, go to definition, references, rename,
formatting, inlay hints and CodeLens:

- **C#** uses Roslyn from the VS Code C# extension (install that extension once).
- **TypeScript/JavaScript, HTML, CSS, JSON**: `cd %APPDATA%\Wyven\servers` and
  `npm install typescript vscode-langservers-extracted` (needs Node.js).
- **Markdown**: live preview next to the file (`Alt m`).

**Refactoring.** Where the language server offers something for the line the cursor rests on,
a 💡 appears at the left of the gutter: click it (or `Ctrl+.`) for quick fixes and refactorings.
`Ctrl+Shift+R` (`Alt c x`) lists only refactorings for the cursor or selection, `Alt c u` source
actions. Select code and press `Alt c m` to extract it into a function or method, `Alt c v` into
a variable or constant; `Alt c l` fixes everything the server can fix by itself (`source.fixAll`,
for example ESLint or Ruff), `Alt c o` organizes imports (Pyright included). `F2` renames: when the
change reaches other files, or with `Shift+Enter` in the name field, the places are listed first
(Enter applies all, Esc cancels). Changed files open as unsaved tabs, so `Ctrl+Z` undoes it.
What is offered depends on the server: rust-analyzer, Roslyn and Pyright offer many refactorings;
the TypeScript 7 server so far mainly quick fixes, rename and organize imports.

## Git

Change bars in the gutter, the Git panel (`Alt g g`) with commit message and changed files,
side-by-side diffs (`Alt g d`, `F8` jumps between changes), sync, branches and blame. Everything
runs in the background with the `git` you have installed.

**Merge conflicts.** `Alt g m` merges another branch into the current one. Where git stops at a
conflict, each block (`<<<<<<<` … `=======` … `>>>>>>>`) is tinted, current side green, incoming
side in the accent color, and a row above it offers *Accept Current | Accept Incoming | Accept
Both*: a click resolves the block. From the keyboard `Alt g k` / `Alt g p` jump to the next or
previous conflict and `Alt g 1`, `2`, `3` accept current, incoming or both at the cursor; the
palette also has "Accept All Current / Incoming" for the whole file. Undo brings a block back. The
Git panel shows the merge (or rebase, cherry-pick, revert) in progress and lists conflicted files
first; Enter opens them. Committing is refused while markers remain; with an empty message the
merge is committed with git's own message, a rebase continues. `Alt g x` (twice) aborts.

## Layouts, colors, brackets

`Alt w l` lists saved layouts: switch with Enter or a click, save the current arrangement under a
name, `Del` deletes one. In CSS, HTML and XAML a small square shows each color (`#1E90FF`, `#fff`,
`rgb(…)`); click it (or `Alt c k`) for a palette. Brackets are colored by depth and indentation
levels have thin guides (settings "Bracket pair colors", "Indent guides", "Color preview").

## Start page, dropping files, closing

**Open files come back.** Each project remembers its open files with cursor, scroll position
and split; opening the project again brings them back (files without a name are not kept).
Only the editor half with the keyboard focus shows a caret, so you always see where typing goes.
Errors that must not be missed (a file that cannot be saved, opened or deleted) show as a card
above the status bar for a few seconds; a click closes it. The minimap only shows where the code
keeps about 90 columns next to it, and in a split only in the focused half.

A single click on a file in the explorer opens it as a **preview tab** (name in italics): the
next single click replaces it. Typing in it or a double click keeps it open. The status bar
always shows the two keys that reach everything, **Search Ctrl+Q** and **Commands Alt**; both
can be clicked. The settings page has a row of categories under its search field that jump to
their group.

**Compact mode** (Alt → v → k, or `compact` in the settings) hides the activity bar and the
panels docked left. Touch the left window edge with the mouse (a 24 px zone) and they float in
over the code without moving it; they go again when the mouse leaves them. A panel there that
gets the focus from the keyboard floats in too.

The interface (tabs, explorer, panel headers, menus, status bar) uses **Segoe UI**; code,
terminal and input fields keep the code font. `[ui] font_family` picks another interface font
(empty = the code font). On a touchpad the editor scrolls by pixels, not whole lines.

Short **animations** (about 100 ms): popups glide into place, the compact side bar slides in,
the mouse wheel scrolls smoothly (a notch still ends exactly three lines further) and an error
card rises from the status bar. A key press stops wheel scrolling still underway, so typing
never waits. `[ui] animations = false` turns them off.

Without an open file Wyven shows a start page: new file, open file or folder, settings, shortcuts,
recent projects and tips; typing starts a new file. Drop files from Windows onto the window to open
them (folders join the workspace). Closing the window with unsaved files asks: save all and close,
close without saving, or cancel.

Brackets and quotes close themselves: typing `(` inserts `()`, typing `)` steps over it, with a
selection the pair goes around it, and `Backspace` in an empty pair removes both.

The status bar is clickable: the position opens "go to line", errors open Problems, the language
and the line breaks (LF/CRLF) can be switched there.

## Problems, build and test

The **Problems** panel (`Alt r p`) lists every error and warning of the project, from the language
servers and from the last build, grouped by file; a click or `Enter` jumps there, and the error
count shows on its icon in the activity bar. `Tab` switches to the output of the last task.

`Ctrl+Shift+B` (or `Alt r b`) builds the project in the background after saving all files: Wyven
finds `dotnet` (.sln/.csproj), `cargo` (Cargo.toml), `npm`/`pnpm`/`yarn`/`bun` (package.json,
only the scripts it has), `go` (go.mod), Maven (pom.xml), Gradle (build.gradle) or Python
(pyproject.toml, requirements.txt: tests with `pytest`). `Alt r t` tests, `Alt r c` cleans,
`Alt r x` stops, `Alt r r` (or ▶ at the right end of the tab bar) runs in a new terminal. Errors
open the Problems panel.

The **Tests** panel (`Alt r e`, the checklist icon) is a test explorer: every test of the project,
grouped by file, with its last result (✓ passed, ✗ failed with the first line of the reason,
– skipped). Wyven finds the tests by reading the files, without a build: Rust `#[test]`, pytest
`test_*` (also in `Test*` classes), Jest and Vitest `test()`/`it()` inside `describe()`, Go
`TestXxx(t *testing.T)` and C# `[Fact]`, `[Theory]`, `[Test]`, `[TestMethod]`. It runs them with the
project's own runner (`cargo test`, `pytest`, Jest/Vitest from `node_modules`, `go test`,
`dotnet test`) and reads each result from its output.

In the panel `r` (or a click on a test's icon) runs the selected test or file, `a` all tests, `f`
the failed ones again, `Enter` opens the test, `Esc` stops a run. Anywhere: `Alt r n` runs the test
the cursor is in (outside a test, all tests of the file), `Alt r a` all, `Alt r f` the failed ones.
The runner's full output and every failure in full are in the Problems panel's output (`Alt r o`).
Saving a file updates its tests.

What ▶ runs: a Python, PHP, shell or PowerShell file runs on its own (Python with the project's
`.venv` if there is one); an HTML page opens in the browser (in a Node project the dev server runs
instead: `npm run dev`, else `start`); otherwise the project; without one the open file if it can
run alone (`node`, `go run`, `java File.java`, C/C++ compiled with gcc/g++ and then started). When
there is nothing to run, ▶ is hidden; its tooltip says what it will do.

**Git changes:** click a change bar left of the text to see the lines of the last commit in a card
below; "Revert" puts them back.

The **Git panel** works with the mouse too: branch button (switch branches), sync/publish button,
message field and commit button; hover a changed file for open and discard buttons, right-click it
for more.

## Terminal

`Alt t` opens a terminal in the folder of the active file (PowerShell 7 if installed). All keys go
to the shell; `Ctrl+Shift+C` / `Ctrl+Shift+V` copy and paste. Choose another shell in the settings.

**Several terminals:** `+` in the terminal header starts another one. From two terminals on, a list
at the right edge switches between them; its × (or a middle click) ends one. The command palette
has "Terminal: New / Close / Next / Previous Terminal". `˅` next to `+` picks a shell (PowerShell,
Command Prompt, Git Bash, WSL); right-click a terminal in the list to rename, color or kill it.

## Debugging (.NET, Python, JavaScript)

`F5` builds and starts the project with netcoredbg (downloaded once into `%APPDATA%\Wyven`),
`F9` toggles breakpoints, `F10` / `F11` / `Shift+F11` step, `Shift+F5` stops, `Ctrl+F5` runs
without the debugger. The Debug panel shows variables, watches and the call stack; `Alt d a`
attaches to a running process (for example Godot).

In a `.py` or `.js` file, `F5` debugs that file instead: Python with debugpy (installed with
pip, or the copy in VS Code's Python Debugger extension), JavaScript with js-debug, VS Code's own
JavaScript debugger. The program runs in a console window of its own, so it can read input.
`Alt d i` installs the missing one: `pip install debugpy` in a terminal, or js-debug downloaded
from GitHub into `%APPDATA%\Wyven\js-debug`.

**Rust, C/C++ and Go.** In a `.rs` file `F5` builds the Cargo project (`cargo build`) and debugs
the program the file belongs to with CodeLLDB; a single `.c`/`.cpp` file is compiled with clang or
gcc (`-g -O0`) first. `Alt d i` downloads CodeLLDB (MIT) from GitHub into
`%APPDATA%\Wyven\codelldb` (or Wyven uses the one of VS Code's CodeLLDB extension). Rust stops on a
panic. In a `.go` file `F5` debugs its package with Delve (`dlv dap`); `Alt d i` runs
`go install github.com/go-delve/delve/cmd/dlv@latest`. The Go support is not tested yet.

**Conditional breakpoints and logpoints.** `Alt d c` asks for a condition for the breakpoint on
the cursor's line (`i == 5`): it only stops when the condition holds (◉ in the gutter). `Alt d l`
makes a logpoint (◆): it does not stop but writes its message to Problems → Output, with
expressions in braces filled in (`total is {total}`). An empty text turns either back into a plain
breakpoint. The debug panel lists them with their condition or message. Messages from the debugger
(and the output of Go programs) also go to Problems → Output.

## AI suggestions

Suggestions are prepared quietly after a short pause and appear gray once you have not typed for
4 seconds (settings "Delay" and "Show after"); the switch in the status bar turns them on and off: `Tab` accepts, `Ctrl+→` takes one word,
`Esc` dismisses. By default they come from a free local model through
[Ollama](https://ollama.com) (`ollama pull qwen2.5-coder:7b-base`); nothing leaves your PC.
Optionally Claude (Haiku or Sonnet) with your own API key (`Alt a k`, stored in the Windows
Credential Manager).

## Claude Code

`Alt a c` starts Claude Code in Wyven's terminal and connects it like the VS Code extension:
Claude Code sees the open file, your selection and the errors, and its edits appear side by side
in Wyven – `Ctrl+Enter` accepts, `Esc` rejects. In another terminal, `/ide` finds Wyven.

## Appearance

`Alt v c` lists Wyven's themes and every VS Code theme you have installed; moving through the
list previews each one, `Enter` keeps it, `Esc` goes back. Theme files can also go into
`%APPDATA%\Wyven\themes`. Further options: minimap (blocks, bar, off), sticky scroll, inlay hints,
CodeLens, fonts and sizes.

## Settings

Your own shortcuts go into `%APPDATA%\Wyven\keymap.toml` (*Preferences: Open Keymap File*
creates it with a list of all command names): `[keys]` with `"ctrl+shift+d" = "view.toggle_word_wrap"`
or `"f12" = "none"`, and `[leader.g]` with `"x" = "git.sync"` for `Alt g x`.

`Alt ,` opens the settings page: all options in groups with a search field. Changes apply
immediately and are written to `%APPDATA%\Wyven\settings.toml`, keeping its comments. You can edit
that file directly too (*Open settings.toml* on the page).

## Plugins

Plugins are WebAssembly files in `%APPDATA%\Wyven\plugins`. They add commands to the search field
and can react to opening, switching and saving files. They run in a sandbox without access to
files, network or programs. See [plugins.md](plugins.md) for writing your own.

## Files Wyven keeps

Everything lives in `%APPDATA%\Wyven`: `settings.toml`, `layout.json` (panels),
`workspaces.json` (added folders), `sessions.json` (open files per project), `recent-projects.txt`, `themes\`, `plugins\`, `servers\`
(web language servers), `netcoredbg\`, and `crash.log` if Wyven ever crashes.
