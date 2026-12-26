# didisas

A Linux ELF disassembler for the terminal, with Vim-style navigation.

Browse functions, follow calls and branches, map assembly back to source, and mark the
instructions you care about. Supports **x86, x86-64, and AArch64**.

## Install

Requirements:

- A recent Rust toolchain and Cargo.
- A C compiler and linker to build the bundled Capstone disassembler.
- `addr2line` from binutils, available on `PATH`, for source mapping. Assembly browsing
  works without it. For cross-architecture binaries, your `addr2line` must support the
  target architecture.

From this repository:

```sh
cargo install --locked --path .
```

Cargo installs the executable into `~/.cargo/bin` by default. Make sure that directory
is on your `PATH`:

```sh
export PATH="$HOME/.cargo/bin:$PATH"
```

To update an existing installation after changing or pulling the source:

```sh
cargo install --locked --path . --force
```

To build and run without installing:

```sh
cargo build --release
./target/release/didisas ./your-program
```

## Start browsing

```sh
didisas ./your-program
didisas ./your-program --function main
didisas ./your-program -f attach_console
```

`--function` selects the first symbol containing the supplied text. This initial
selection is case-sensitive; the interactive fuzzy search is separate.

The assembly pane starts with keyboard focus. Press `Tab` to switch to the function
list and use `j` / `k` to select a function, then `Tab` to return to assembly. The
focused pane has a cyan border.

A typical session:

1. Press `/`, type part of a function name, and press `Enter` to open a match.
2. Move through instructions with `j` / `k`.
3. Press `Enter` on a direct call or jump to follow it; `Ctrl-o` returns.
4. Press `Space` to mark an instruction, or `r` to track writes to a register.
5. Press `q` to quit. Inside a prompt, `Esc` cancels first.

## Keys

### Navigation and layout

| Key | Action |
| --- | --- |
| `j` / `k`, `↓` / `↑` | Move down / up in the focused pane |
| `Ctrl-d` / `Ctrl-u` | Move down / up ten rows |
| `g` / `G`, `Home` / `End` | First / last row |
| `Tab` | Switch focus between functions and assembly |
| `F` / `B` | Next / previous function |
| `Enter`, `l` | Follow the current instruction's direct target |
| `Ctrl-o` / `Ctrl-i` | Back / forward through navigation history |
| `/` | Open fuzzy function search |
| `:` | Enter an instruction address |
| `Space` | Toggle a highlight on the current assembly instruction |
| `r` | Choose a register to track |
| `n` / `N` | Next / previous register write in the current function |
| `R` | Clear register tracking |
| `x` | Show / hide raw instruction bytes; hidden by default |
| `[` / `]` | Make the source pane narrower / wider |
| `q`, `Ctrl-c` | Quit outside prompts |

Some terminals send the same key code for `Ctrl-i` and `Tab`, which can make forward
navigation unavailable through that shortcut.

### Function search

Press `/` to open the search popup. Matching letters are highlighted and results update
as you type. Letters match in order, ignoring ASCII case: `vac` can find
`root.Vm.attach_console`. Exact names, consecutive letters, and symbol boundaries
receive higher scores.

| Key | Action in search |
| --- | --- |
| `↑` / `↓` | Previous / next result |
| `Ctrl-k` / `Ctrl-j` | Previous / next result |
| `Ctrl-p` / `Ctrl-n` | Previous / next result |
| `Backspace` | Edit the query |
| `Enter` | Jump to the selected function |
| `Esc`, `Ctrl-c` | Cancel without changing location |

Plain `j` and `k` are query characters while searching. Selecting a result does not
move the assembly cursor until you press `Enter`. After jumping, `Ctrl-o` returns to
your previous instruction.

### Jump to an address

Type `:400830` or `:0x400830`, then press `Enter`. Addresses are always hexadecimal,
with an optional `0x` / `0X` prefix. A jump can select an instruction in another function.

Use the **ELF virtual address displayed in the assembly pane**, not a file offset or
an ASLR-adjusted runtime address. The address must be the start of a decoded instruction;
invalid or unknown addresses leave your current location unchanged.

In the address prompt, `↑` / `↓` or `Ctrl-p` / `Ctrl-n` recall older / newer entries.
Moving past the newest entry restores your unfinished input. The prompt remembers
the last 100 nonempty submitted commands during the session, skipping consecutive
duplicates. `Esc` cancels; `Ctrl-o` returns after a successful jump.

## Reading the assembly

Mnemonics, registers, immediates, and memory operands have syntax highlighting.
Direct calls are annotated with a known function name and an offset where applicable:

```text
call  0x401230  <some_function>
call  0x401238  <some_function+0x8>
call  rax       <indirect>
```

Unresolved direct calls are labeled `<unknown>`. Function names come from ELF symbols.

| Marker | Meaning |
| --- | --- |
| `▶` at the left edge | Current instruction |
| Cyan `◆` | Destination of a local jump |
| Green `→` and background | Destination of the selected local jump |
| Amber `●` and background | Instruction you highlighted with `Space` |
| Blue `W` | Instruction that writes the tracked register |

Selecting a local jump draws a perf-style gutter between it and its destination:

```text
┌─  00401000  jne  0x401008
│   00401002  mov  eax, ebx
└▶  00401008  ret
```

The gutter also handles backward jumps and never scrolls the viewport to reveal a
destination. Press `Enter` to follow the jump. Multiple manual highlights can coexist
and remain marked as you navigate; press `Space` again on a marked instruction to
remove its highlight.

## Register-write tracking

Press `r`, enter a register such as `rax`, `r14`, `ymm0`, or `x0`, and press `Enter`.
Writers get a blue `W` marker and row background. The assembly pane's bottom border
shows which register family is being tracked.

- `n` / `N` jump to the next / previous write, wrapping within the current function.
- `R` clears tracking; `Esc` cancels register entry.
- Tracking follows you between functions. Each function is analyzed on demand and cached.

Partial-register writes count: `eax`, `ax`, `al`, and `ah` all match `rax`; `w0` matches
`x0`. SIMD views such as `xmm0` / `ymm0` / `zmm0` share a family too. Explicit and
implicit writes are included, such as `mul` writing `rax` / `rdx`, stack-pointer updates,
and AArch64 base-register writeback.

This is static instruction analysis. Conditional writes are marked even if their
condition might be false. Tracking does not establish which definition reaches a use,
trace execution, or infer what registers a called function might overwrite.

## Source mapping

Build the inspected program with DWARF debug information and keep its source files
at the paths recorded in that information. For example:

```sh
cc -g -O0 example.c -o example
didisas ./example --function main
```

For a Rust project, a normal debug build includes debug information by default:

```sh
cargo build
didisas ./target/debug/your-program
```

The source pane follows the selected instruction and highlights its mapped source
line. Source locations are resolved with `addr2line` on a background worker and cached.
While a lookup is pending, the pane shows `Resolving source location…`.

At widths of 140 columns or more, the function list is capped at 38 columns and the
remaining space is split equally between assembly and source. Press `[` / `]` to
adjust that split. At 80–139 columns, only functions and assembly are shown; below
80 columns, only assembly is shown.

If source is missing, check that `addr2line` is on `PATH`, the binary has debug line
information, the recorded source files are readable, and the terminal is wide enough
to display the source pane. Optimized code can map several instructions to one line
or jump between source lines as instructions are reordered.

## Current scope

- Linux and ELF only. Supported architectures are x86, x86-64, and AArch64.
- Function discovery requires usable static or dynamic ELF function symbols. Missing
  functions are not recovered from stripped code; binaries without usable function
  symbols are rejected.
- Linked executables and shared objects are the intended inputs. Relocatable `.o`
  files are not reliably supported because relocation handling is not implemented.
- Indirect calls and jumps are not resolved to runtime destinations.
- The navigation stack records browsing locations, not a live process call stack.
- Highlights, address history, and register tracking last for the current session only.
- Functions are currently disassembled before the first frame, so large binaries can
  take time to open. DWARF lookup and register-write analysis are deferred.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```
