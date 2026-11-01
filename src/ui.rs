use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap},
};

use crate::app::{App, Focus};

pub fn draw(frame: &mut Frame, app: &mut App) {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(5), Constraint::Length(1)])
        .split(frame.area());
    let body = vertical[0];
    if body.width >= 140 {
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Percentage(20),
                Constraint::Percentage(60),
                Constraint::Percentage(20),
            ])
            .split(body);
        draw_functions(frame, app, columns[0]);
        draw_disassembly(frame, app, columns[1]);
        draw_source(frame, app, columns[2]);
    } else if body.width >= 80 {
        let columns = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(28), Constraint::Percentage(72)])
            .split(body);
        draw_functions(frame, app, columns[0]);
        draw_disassembly(frame, app, columns[1]);
    } else {
        draw_disassembly(frame, app, body);
    }
    frame.render_widget(
        Paragraph::new(format!(
            "{}  │  {}",
            app.program.path.display(),
            app.message
        ))
        .style(Style::default().fg(Color::DarkGray)),
        vertical[1],
    );
}

fn border(focused: bool) -> Style {
    Style::default().fg(if focused {
        Color::Cyan
    } else {
        Color::DarkGray
    })
}

fn draw_functions(frame: &mut Frame, app: &mut App, area: Rect) {
    let items: Vec<ListItem> = app
        .program
        .functions
        .iter()
        .map(|function| {
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("{:08x} ", function.address),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::raw(&function.name),
            ]))
        })
        .collect();
    let list = List::new(items)
        .block(
            Block::default()
                .title(format!(" Functions ({}) ", app.program.functions.len()))
                .borders(Borders::ALL)
                .border_style(border(app.focus == Focus::Functions)),
        )
        .highlight_style(
            Style::default()
                .bg(Color::Rgb(35, 45, 55))
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("› ");
    let mut state = ListState::default().with_selected(Some(app.function));
    keep_visible(
        &mut app.function_offset,
        app.function,
        area.height.saturating_sub(2) as usize,
    );
    *state.offset_mut() = app.function_offset;
    frame.render_stateful_widget(list, area, &mut state);
}

fn draw_disassembly(frame: &mut Frame, app: &mut App, area: Rect) {
    keep_visible(
        &mut app.disassembly_offset,
        app.row,
        area.height.saturating_sub(2) as usize,
    );
    let disassembly_offset = app.disassembly_offset;
    let function = app.current_function();
    let mnemonic_width = function
        .instructions
        .iter()
        .map(|instruction| instruction.mnemonic.len())
        .max()
        .unwrap_or(0);
    let targets = app.jump_targets();
    let selected_target = app
        .current_instruction()
        .filter(|instruction| instruction.is_jump())
        .and_then(|instruction| instruction.target)
        .filter(|target| function.address_to_row.contains_key(target));
    let selected_target_row =
        selected_target.and_then(|target| function.address_to_row.get(&target).copied());
    let items: Vec<ListItem> = function
        .instructions
        .iter()
        .enumerate()
        .map(|(row, instruction)| {
            let marker = if targets.contains(&instruction.address) {
                "◆"
            } else {
                " "
            };
            let is_selected_target = selected_target == Some(instruction.address);
            let flow_gutter = selected_target_row
                .map(|target_row| jump_gutter(row, app.row, target_row))
                .unwrap_or("  ");
            let operands = if instruction.is_call() {
                match instruction
                    .target
                    .and_then(|target| app.program.function_label(target))
                {
                    Some((name, 0)) => format!("{}  <{}>", instruction.operands, name),
                    Some((name, offset)) => {
                        format!("{}  <{}+{offset:#x}>", instruction.operands, name)
                    }
                    None if instruction.target.is_some() => {
                        format!("{}  <unknown>", instruction.operands)
                    }
                    None => format!("{}  <indirect>", instruction.operands),
                }
            } else {
                instruction.operands.clone()
            };
            let mut spans = vec![
                Span::styled(
                    flow_gutter,
                    Style::default()
                        .fg(Color::LightGreen)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(
                        "{} {:08x}  ",
                        if is_selected_target { "→" } else { marker },
                        instruction.address
                    ),
                    Style::default().fg(if is_selected_target {
                        Color::LightGreen
                    } else if marker == "◆" {
                        Color::Cyan
                    } else {
                        Color::DarkGray
                    }),
                ),
            ];
            if app.show_bytes {
                let bytes = instruction
                    .bytes
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                spans.push(Span::styled(
                    format!("{bytes:<23} "),
                    Style::default().fg(Color::DarkGray),
                ));
            }
            spans.push(Span::styled(
                format!("{:<mnemonic_width$}  ", instruction.mnemonic),
                mnemonic_style(instruction),
            ));
            spans.extend(highlight_operands(&operands));
            ListItem::new(Line::from(spans)).style(if is_selected_target {
                Style::default()
                    .bg(Color::Rgb(25, 60, 40))
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            })
        })
        .collect();
    let target_hint = selected_target
        .and_then(|target| {
            function
                .address_to_row
                .get(&target)
                .map(|row| (target, *row))
        })
        .map(|(target, target_row)| {
            let direction = if target_row < app.row { "↑" } else { "↓" };
            format!(
                "  jump {direction} {target:#x} ({} rows)",
                app.row.abs_diff(target_row)
            )
        })
        .unwrap_or_default();
    let title = format!(
        " {}  {:#x}+{:#x}  history:{}{} ",
        function.name,
        function.address,
        function.size,
        app.history.len(),
        target_hint
    );
    let list = List::new(items)
        .block(
            Block::default()
                .title(title)
                .borders(Borders::ALL)
                .border_style(border(app.focus == Focus::Disassembly)),
        )
        .highlight_style(Style::default().bg(Color::Rgb(35, 45, 55)))
        .highlight_symbol("▶ ");
    let mut state = ListState::default().with_selected(Some(app.row));
    *state.offset_mut() = disassembly_offset;
    frame.render_stateful_widget(list, area, &mut state);
}

fn keep_visible(offset: &mut usize, selected: usize, visible_rows: usize) {
    if visible_rows == 0 || selected < *offset {
        *offset = selected;
    } else if selected >= offset.saturating_add(visible_rows) {
        *offset = selected + 1 - visible_rows;
    }
}

fn jump_gutter(row: usize, source: usize, target: usize) -> &'static str {
    if source < target {
        match row {
            row if row == source => "┌─",
            row if row == target => "└▶",
            row if row > source && row < target => "│ ",
            _ => "  ",
        }
    } else if target < source {
        match row {
            row if row == target => "┌▶",
            row if row == source => "└─",
            row if row > target && row < source => "│ ",
            _ => "  ",
        }
    } else {
        "↻ "
    }
}

fn mnemonic_style(instruction: &crate::binary::Instruction) -> Style {
    let mnemonic = instruction.mnemonic.as_str();
    let color = if instruction.is_jump() {
        Color::LightMagenta
    } else if instruction.is_call() {
        Color::LightYellow
    } else if mnemonic.starts_with("ret") {
        Color::LightRed
    } else if matches!(mnemonic, "cmp" | "test" | "cmn" | "tst") {
        Color::Yellow
    } else if mnemonic.starts_with("mov")
        || matches!(
            mnemonic,
            "lea" | "ldr" | "ldp" | "str" | "stp" | "adr" | "adrp"
        )
    {
        Color::LightBlue
    } else if matches!(mnemonic, "push" | "pop" | "enter" | "leave") {
        Color::LightCyan
    } else if matches!(
        mnemonic,
        "add"
            | "sub"
            | "mul"
            | "imul"
            | "div"
            | "idiv"
            | "and"
            | "orr"
            | "or"
            | "xor"
            | "eor"
            | "shl"
            | "shr"
            | "sar"
    ) {
        Color::LightGreen
    } else {
        Color::White
    };
    Style::default().fg(color).add_modifier(Modifier::BOLD)
}

fn highlight_operands(operands: &str) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut token = String::new();
    let flush = |token: &mut String, spans: &mut Vec<Span<'static>>| {
        if token.is_empty() {
            return;
        }
        let style = if is_register(token) {
            Style::default().fg(Color::Cyan)
        } else if is_immediate(token) {
            Style::default().fg(Color::LightMagenta)
        } else {
            Style::default().fg(Color::White)
        };
        spans.push(Span::styled(std::mem::take(token), style));
    };

    for character in operands.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '_' | '.' | '#' | '$') {
            token.push(character);
        } else {
            flush(&mut token, &mut spans);
            let color = match character {
                '[' | ']' => Color::LightYellow,
                '<' | '>' => Color::LightGreen,
                '+' | '-' | '*' => Color::DarkGray,
                _ => Color::White,
            };
            spans.push(Span::styled(
                character.to_string(),
                Style::default().fg(color),
            ));
        }
    }
    flush(&mut token, &mut spans);
    spans
}

fn is_immediate(token: &str) -> bool {
    let token = token.trim_start_matches(['#', '$']);
    token.starts_with("0x") || token.chars().all(|character| character.is_ascii_digit())
}

fn is_register(token: &str) -> bool {
    let token = token.to_ascii_lowercase();
    if matches!(
        token.as_str(),
        "rax"
            | "rbx"
            | "rcx"
            | "rdx"
            | "rsi"
            | "rdi"
            | "rbp"
            | "rsp"
            | "rip"
            | "eax"
            | "ebx"
            | "ecx"
            | "edx"
            | "esi"
            | "edi"
            | "ebp"
            | "esp"
            | "eip"
            | "ax"
            | "bx"
            | "cx"
            | "dx"
            | "si"
            | "di"
            | "bp"
            | "sp"
            | "al"
            | "ah"
            | "bl"
            | "bh"
            | "cl"
            | "ch"
            | "dl"
            | "dh"
            | "lr"
            | "fp"
            | "xzr"
            | "wzr"
    ) {
        return true;
    }
    let numbered = |prefix: &str, max: u8| {
        token
            .strip_prefix(prefix)
            .and_then(|suffix| suffix.trim_end_matches(['b', 'w', 'd']).parse::<u8>().ok())
            .is_some_and(|number| number <= max)
    };
    numbered("r", 15)
        || numbered("x", 31)
        || numbered("w", 31)
        || [
            "xmm", "ymm", "zmm", "mm", "st", "cr", "dr", "v", "q", "d", "s", "h", "b",
        ]
        .iter()
        .any(|prefix| numbered(prefix, 31))
}

fn draw_source(frame: &mut Frame, app: &App, area: Rect) {
    let Some((location, source)) = app.source_lines(area.height.saturating_sub(3) as u32 / 2)
    else {
        let detail = if app.source_lookup_pending() {
            "Resolving source location…"
        } else {
            "No readable DWARF source location.\n\nBuild with debug info (`-g`) and keep the source files to enable mapping."
        };
        frame.render_widget(
            Paragraph::new(detail).wrap(Wrap { trim: false }).block(
                Block::default()
                    .title(" Source ")
                    .borders(Borders::ALL)
                    .border_style(border(false)),
            ),
            area,
        );
        return;
    };
    let lines: Vec<Line> = source
        .into_iter()
        .map(|(number, text)| {
            let selected = number == location.line;
            Line::from(vec![
                Span::styled(
                    format!("{:>5} {} ", number, if selected { "▶" } else { " " }),
                    Style::default().fg(if selected {
                        Color::Cyan
                    } else {
                        Color::DarkGray
                    }),
                ),
                Span::styled(
                    text,
                    if selected {
                        Style::default()
                            .bg(Color::Rgb(35, 45, 55))
                            .add_modifier(Modifier::BOLD)
                    } else {
                        Style::default()
                    },
                ),
            ])
        })
        .collect();
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::default()
                .title(format!(" {}:{} ", location.file.display(), location.line))
                .borders(Borders::ALL),
        ),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::jump_gutter;

    #[test]
    fn rendered_operands_are_separated_and_aligned_after_long_mnemonics() {
        use crate::{
            app::App,
            binary::{Function, Instruction, Program},
        };
        use ratatui::{Terminal, backend::TestBackend};

        let instructions = [
            ("mov", "eax, ebx"),
            ("vpmovmskb", "eax, ymm0"),
            ("vzeroall", ""),
        ]
        .into_iter()
        .enumerate()
        .map(|(row, (mnemonic, operands))| Instruction {
            address: 0x400830 + row as u64,
            bytes: vec![0x90],
            mnemonic: mnemonic.into(),
            operands: operands.into(),
            target: None,
        })
        .collect();
        let mut app = App::new(Program {
            path: "fixture".into(),
            functions: vec![Function {
                name: "fixture".into(),
                address: 0x400830,
                size: 3,
                instructions,
                address_to_row: Default::default(),
            }],
            function_by_address: Default::default(),
        });
        for show_bytes in [false, true] {
            app.show_bytes = show_bytes;
            let mut terminal = Terminal::new(TestBackend::new(100, 6)).unwrap();
            terminal
                .draw(|frame| super::draw_disassembly(frame, &mut app, frame.area()))
                .unwrap();
            let buffer = terminal.backend().buffer();
            let row_text = |row| {
                (0..100)
                    .map(|column| buffer[(column, row)].symbol())
                    .collect::<String>()
            };
            let short = row_text(1);
            let long = row_text(2);
            assert!(short.contains("mov        eax, ebx"), "{short}");
            assert!(long.contains("vpmovmskb  eax, ymm0"), "{long}");
            assert_eq!(
                short[..short.find("eax").unwrap()].chars().count(),
                long[..long.find("eax").unwrap()].chars().count()
            );
        }
    }

    #[test]
    fn draws_forward_and_backward_jump_gutters() {
        assert_eq!(
            (0..=3)
                .map(|row| jump_gutter(row, 0, 3))
                .collect::<Vec<_>>(),
            ["┌─", "│ ", "│ ", "└▶"]
        );
        assert_eq!(
            (0..=3)
                .map(|row| jump_gutter(row, 3, 0))
                .collect::<Vec<_>>(),
            ["┌▶", "│ ", "│ ", "└─"]
        );
    }
}
