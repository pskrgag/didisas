use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    fs,
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
    thread,
};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::{binary::Program, source::SourceLocation};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Functions,
    Disassembly,
}

pub struct App {
    pub program: Program,
    pub function: usize,
    pub row: usize,
    pub function_offset: usize,
    pub disassembly_offset: usize,
    pub show_bytes: bool,
    pub source_percent: u16,
    pub highlighted_instructions: HashSet<u64>,
    pub focus: Focus,
    pub history: Vec<(usize, usize)>,
    pub forward: Vec<(usize, usize)>,
    pub message: String,
    pub address_input: Option<String>,
    pub function_search: Option<crate::search::FunctionSearch>,
    address_commands: Vec<String>,
    address_history_position: Option<usize>,
    address_draft: String,
    pub register_input: Option<String>,
    pub tracked_register: Option<String>,
    register_writes: HashMap<usize, Vec<HashSet<String>>>,
    source_cache: RefCell<HashMap<u64, Option<SourceLocation>>>,
    source_pending: RefCell<HashSet<u64>>,
    source_requests: Sender<(PathBuf, u64)>,
    source_results: RefCell<Receiver<(u64, Option<SourceLocation>)>>,
}

impl App {
    pub fn new(program: Program) -> Self {
        let (request_tx, request_rx) = mpsc::channel::<(PathBuf, u64)>();
        let (result_tx, result_rx) = mpsc::channel();
        thread::Builder::new()
            .name("dwarf-source-lookup".into())
            .spawn(move || {
                while let Ok((path, address)) = request_rx.recv() {
                    let location = crate::source::location(&path, address);
                    if result_tx.send((address, location)).is_err() {
                        break;
                    }
                }
            })
            .expect("failed to start source lookup worker");
        Self {
            program,
            function: 0,
            row: 0,
            function_offset: 0,
            disassembly_offset: 0,
            show_bytes: false,
            source_percent: 50,
            highlighted_instructions: HashSet::new(),
            focus: Focus::Disassembly,
            history: Vec::new(),
            forward: Vec::new(),
            message:
                "j/k move  / functions  r register  Space highlight  : address  Enter follow  Ctrl-o/i history  [/] source width  q quit"
                    .into(),
            address_input: None,
            function_search: None,
            address_commands: Vec::new(),
            address_history_position: None,
            address_draft: String::new(),
            register_input: None,
            tracked_register: None,
            register_writes: HashMap::new(),
            source_cache: RefCell::new(HashMap::new()),
            source_pending: RefCell::new(HashSet::new()),
            source_requests: request_tx,
            source_results: RefCell::new(result_rx),
        }
    }

    pub fn select_matching_function(&mut self, query: &str) {
        if let Some(index) = self
            .program
            .functions
            .iter()
            .position(|f| f.name.contains(query))
        {
            self.function = index;
        } else {
            self.message = format!("no function matching {query:?}");
        }
    }

    pub fn current_function(&self) -> &crate::binary::Function {
        &self.program.functions[self.function]
    }
    pub fn current_instruction(&self) -> Option<&crate::binary::Instruction> {
        self.current_function().instructions.get(self.row)
    }

    pub fn jump_targets(&self) -> HashSet<u64> {
        self.current_function()
            .instructions
            .iter()
            .filter(|instruction| instruction.is_jump())
            .filter_map(|i| i.target)
            .filter(|target| self.current_function().address_to_row.contains_key(target))
            .collect()
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        if self.function_search.is_some() {
            self.handle_function_search_key(key);
            return false;
        }
        if self.address_input.is_some() && self.register_input.is_none() {
            let direction = match key.code {
                KeyCode::Up => Some(true),
                KeyCode::Down => Some(false),
                KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(true),
                KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(false),
                _ => None,
            };
            if let Some(older) = direction {
                self.browse_address_history(older);
                return false;
            }
        }
        let register_prompt = self.register_input.is_some();
        let prompt = if register_prompt {
            &mut self.register_input
        } else {
            &mut self.address_input
        };
        if let Some(input) = prompt {
            match key.code {
                KeyCode::Esc => *prompt = None,
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    *prompt = None;
                }
                KeyCode::Enter => {
                    let input = prompt.take().unwrap();
                    if register_prompt {
                        self.track_register(&input);
                    } else {
                        let command = input.trim();
                        if !command.is_empty()
                            && self
                                .address_commands
                                .last()
                                .is_none_or(|last| last != command)
                        {
                            if self.address_commands.len() == 100 {
                                self.address_commands.remove(0);
                            }
                            self.address_commands.push(command.to_owned());
                        }
                        self.jump_to_address(&input);
                    }
                }
                KeyCode::Backspace => {
                    input.pop();
                }
                KeyCode::Char(character)
                    if !key
                        .modifiers
                        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                        && character.is_ascii()
                        && !character.is_control() =>
                {
                    input.push(character);
                }
                _ => {}
            }
            return false;
        }
        if key.code == KeyCode::Char('q')
            || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
        {
            return true;
        }
        match key.code {
            KeyCode::Char('/') => {
                self.function_search = Some(crate::search::FunctionSearch::new(
                    &self.program.functions,
                    self.function,
                ));
            }
            KeyCode::Char('r') => self.register_input = Some(String::new()),
            KeyCode::Char('R') => {
                self.tracked_register = None;
                self.message = "register tracking cleared".into();
            }
            KeyCode::Char('n') => self.next_register_write(false),
            KeyCode::Char('N') => self.next_register_write(true),
            KeyCode::Char(' ')
                if self.focus == Focus::Disassembly && key.kind == KeyEventKind::Press =>
            {
                if let Some(address) = self
                    .current_instruction()
                    .map(|instruction| instruction.address)
                    && !self.highlighted_instructions.insert(address)
                {
                    self.highlighted_instructions.remove(&address);
                }
            }
            KeyCode::Char(':') => {
                self.address_input = Some(String::new());
                self.address_history_position = None;
                self.address_draft.clear();
            }
            KeyCode::Tab => {
                self.focus = if self.focus == Focus::Functions {
                    Focus::Disassembly
                } else {
                    Focus::Functions
                }
            }
            KeyCode::Char('x') => self.show_bytes = !self.show_bytes,
            KeyCode::Char('[') => {
                self.source_percent = self.source_percent.saturating_sub(5).max(25);
                self.message = format!(
                    "source width: {}% of workspace  ·  [ narrower / ] wider",
                    self.source_percent
                );
            }
            KeyCode::Char(']') => {
                self.source_percent = (self.source_percent + 5).min(75);
                self.message = format!(
                    "source width: {}% of workspace  ·  [ narrower / ] wider",
                    self.source_percent
                );
            }
            KeyCode::Char('j') | KeyCode::Down => self.move_down(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_up(1),
            KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.move_down(10)
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => self.move_up(10),
            KeyCode::Char('g') | KeyCode::Home => self.go_first(),
            KeyCode::Char('G') | KeyCode::End => self.go_last(),
            KeyCode::Enter | KeyCode::Char('l') => self.follow_target(),
            KeyCode::Char('o') if key.modifiers.contains(KeyModifiers::CONTROL) => self.go_back(),
            KeyCode::Char('i') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.go_forward()
            }
            KeyCode::Char('F') => self.next_function(),
            KeyCode::Char('B') => self.previous_function(),
            _ => {}
        }
        false
    }

    fn handle_function_search_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        let search = self.function_search.as_mut().unwrap();
        match key.code {
            KeyCode::Esc => self.function_search = None,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.function_search = None
            }
            KeyCode::Up => search.move_selection(true),
            KeyCode::Down => search.move_selection(false),
            KeyCode::Char('k' | 'p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                search.move_selection(true)
            }
            KeyCode::Char('j' | 'n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                search.move_selection(false)
            }
            KeyCode::Enter => {
                if let Some(&(function, _)) = search.matches.get(search.selected) {
                    if (self.function, self.row) != (function, 0) {
                        self.history.push((self.function, self.row));
                        self.forward.clear();
                        self.function = function;
                        self.row = 0;
                    }
                    self.focus = Focus::Disassembly;
                    self.function_search = None;
                }
            }
            KeyCode::Backspace => {
                search.query.pop();
                search.update(&self.program.functions);
            }
            KeyCode::Char(character)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
                    && character.is_ascii()
                    && !character.is_control() =>
            {
                search.query.push(character);
                search.update(&self.program.functions);
            }
            _ => {}
        }
    }

    fn browse_address_history(&mut self, older: bool) {
        if self.address_commands.is_empty() || (!older && self.address_history_position.is_none()) {
            return;
        }
        self.address_history_position = if older {
            Some(match self.address_history_position {
                Some(position) => position.saturating_sub(1),
                None => {
                    self.address_draft = self.address_input.clone().unwrap_or_default();
                    self.address_commands.len() - 1
                }
            })
        } else {
            self.address_history_position.and_then(|position| {
                (position + 1 < self.address_commands.len()).then_some(position + 1)
            })
        };
        self.address_input = Some(match self.address_history_position {
            Some(position) => self.address_commands[position].clone(),
            None => std::mem::take(&mut self.address_draft),
        });
    }

    fn track_register(&mut self, input: &str) {
        let Some(register) = crate::binary::register_family(input, self.program.architecture)
        else {
            self.message = format!("unknown register: {input:?}");
            return;
        };
        self.tracked_register = Some(register);
        self.focus = Focus::Disassembly;
        self.message =
            "W = register write (including aliases)  ·  n/N next/previous  ·  R clear".into();
        self.ensure_register_writes();
    }

    pub fn ensure_register_writes(&mut self) {
        if self.tracked_register.is_some() && !self.register_writes.contains_key(&self.function) {
            match crate::binary::register_writes(self.current_function(), self.program.architecture)
            {
                Ok(writes) => {
                    self.register_writes.insert(self.function, writes);
                }
                Err(error) => {
                    self.message = format!("register analysis failed: {error}");
                    self.tracked_register = None;
                }
            }
        }
    }

    pub fn is_register_write(&self, row: usize) -> bool {
        self.tracked_register.as_ref().is_some_and(|register| {
            self.register_writes
                .get(&self.function)
                .and_then(|writes| writes.get(row))
                .is_some_and(|written| written.contains(register))
        })
    }

    fn next_register_write(&mut self, backwards: bool) {
        if self.tracked_register.is_none() {
            return;
        }
        self.ensure_register_writes();
        let len = self.current_function().instructions.len();
        let destination = if backwards {
            (0..self.row)
                .rev()
                .chain((self.row..len).rev())
                .find(|&row| self.is_register_write(row))
        } else {
            (self.row + 1..len)
                .chain(0..=self.row)
                .find(|&row| self.is_register_write(row))
        };
        if let Some(row) = destination {
            if row != self.row {
                self.history.push((self.function, self.row));
                self.forward.clear();
                self.row = row;
            }
            self.focus = Focus::Disassembly;
        } else {
            self.message = "no writes to the tracked register in this function".into();
        }
    }

    fn jump_to_address(&mut self, input: &str) {
        let text = input.trim();
        let digits = text
            .strip_prefix("0x")
            .or_else(|| text.strip_prefix("0X"))
            .unwrap_or(text);
        let Ok(address) = u64::from_str_radix(digits, 16) else {
            self.message = format!("invalid hex address: {text:?}");
            return;
        };
        let destination = self
            .current_function()
            .address_to_row
            .get(&address)
            .map(|&row| (self.function, row))
            .or_else(|| {
                let function = self.program.function_containing(address)?;
                let row = *self.program.functions[function]
                    .address_to_row
                    .get(&address)?;
                Some((function, row))
            });
        let Some(destination) = destination else {
            self.message = format!("no decoded instruction starts at {address:#x}");
            return;
        };
        if destination != (self.function, self.row) {
            self.history.push((self.function, self.row));
            self.forward.clear();
            (self.function, self.row) = destination;
        }
        self.focus = Focus::Disassembly;
        self.message = format!("jumped to {address:#x}  ·  Ctrl-o back");
    }

    fn move_down(&mut self, amount: usize) {
        match self.focus {
            Focus::Functions => self.select_function(
                (self.function + amount).min(self.program.functions.len() - 1),
                false,
            ),
            Focus::Disassembly => {
                self.row = (self.row + amount)
                    .min(self.current_function().instructions.len().saturating_sub(1))
            }
        }
    }
    fn move_up(&mut self, amount: usize) {
        match self.focus {
            Focus::Functions => self.select_function(self.function.saturating_sub(amount), false),
            Focus::Disassembly => self.row = self.row.saturating_sub(amount),
        }
    }
    fn go_first(&mut self) {
        if self.focus == Focus::Functions {
            self.select_function(0, false)
        } else {
            self.row = 0
        }
    }
    fn go_last(&mut self) {
        if self.focus == Focus::Functions {
            self.select_function(self.program.functions.len() - 1, false)
        } else {
            self.row = self.current_function().instructions.len().saturating_sub(1)
        }
    }
    fn next_function(&mut self) {
        self.select_function(
            (self.function + 1).min(self.program.functions.len() - 1),
            true,
        )
    }
    fn previous_function(&mut self) {
        self.select_function(self.function.saturating_sub(1), true)
    }

    fn select_function(&mut self, function: usize, remember: bool) {
        if function == self.function {
            return;
        }
        if remember {
            self.history.push((self.function, self.row));
            self.forward.clear();
        }
        self.function = function;
        self.row = 0;
    }
    fn follow_target(&mut self) {
        let Some(target) = self.current_instruction().and_then(|i| i.target) else {
            self.message = "instruction has no direct target".into();
            return;
        };
        self.history.push((self.function, self.row));
        self.forward.clear();
        if let Some(&row) = self.current_function().address_to_row.get(&target) {
            self.row = row;
            return;
        }
        if let Some(function) = self.program.function_containing(target) {
            self.function = function;
            self.row = self
                .current_function()
                .address_to_row
                .get(&target)
                .copied()
                .unwrap_or(0);
        } else {
            self.history.pop();
            self.message = format!("target {target:#x} is not in a known function");
        }
    }
    fn go_back(&mut self) {
        if let Some(place) = self.history.pop() {
            self.forward.push((self.function, self.row));
            (self.function, self.row) = place;
        }
    }
    fn go_forward(&mut self) {
        if let Some(place) = self.forward.pop() {
            self.history.push((self.function, self.row));
            (self.function, self.row) = place;
        }
    }

    pub fn source_lines(&self, radius: u32) -> Option<(SourceLocation, Vec<(u32, String)>)> {
        while let Ok((address, location)) = self.source_results.borrow_mut().try_recv() {
            self.source_pending.borrow_mut().remove(&address);
            self.source_cache.borrow_mut().insert(address, location);
        }
        let address = self.current_instruction()?.address;
        let location = if let Some(cached) = self.source_cache.borrow().get(&address) {
            cached.clone()
        } else {
            if self.source_pending.borrow_mut().insert(address) {
                let _ = self
                    .source_requests
                    .send((self.program.path.clone(), address));
            }
            None
        }?;
        let text = fs::read_to_string(&location.file).ok()?;
        let start = location.line.saturating_sub(radius).max(1);
        let end = location.line.saturating_add(radius);
        let lines = text
            .lines()
            .enumerate()
            .filter_map(|(index, text)| {
                let number = index as u32 + 1;
                (number >= start && number <= end).then(|| (number, text.to_owned()))
            })
            .collect();
        Some((location, lines))
    }

    pub fn source_lookup_pending(&self) -> bool {
        self.current_instruction()
            .is_some_and(|instruction| self.source_pending.borrow().contains(&instruction.address))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binary::{Function, Instruction};

    fn app() -> App {
        let functions = [0x400000, 0xffff_0000_0000_1000]
            .into_iter()
            .map(|address| {
                let instructions: Vec<_> = [address, address + 4]
                    .into_iter()
                    .map(|address| Instruction {
                        address,
                        bytes: vec![0; 4],
                        mnemonic: "nop".into(),
                        operands: String::new(),
                        target: None,
                    })
                    .collect();
                Function {
                    name: format!("function_{address:x}"),
                    address,
                    size: 8,
                    address_to_row: instructions
                        .iter()
                        .enumerate()
                        .map(|(row, instruction)| (instruction.address, row))
                        .collect(),
                    instructions,
                }
            })
            .collect::<Vec<_>>();
        App::new(Program {
            architecture: object::Architecture::X86_64,
            path: "fixture".into(),
            function_by_address: functions
                .iter()
                .enumerate()
                .map(|(index, function)| (function.address, index))
                .collect(),
            functions,
        })
    }

    fn type_address(app: &mut App, text: &str) {
        app.handle_key(KeyEvent::new(KeyCode::Char(':'), KeyModifiers::NONE));
        for character in text.chars() {
            assert!(!app.handle_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE)));
        }
    }

    #[test]
    fn fuzzy_function_search_renders_matches_and_jumps_with_history() {
        use ratatui::{Terminal, backend::TestBackend};

        let mut app = app();
        app.program.functions[0].name = "kernel.boot".into();
        app.program.functions[1].name = "kernel.jump_to_console".into();
        app.row = 1;
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(key(KeyCode::Char('/')));
        for character in "kjc".chars() {
            assert!(!app.handle_key(key(KeyCode::Char(character))));
        }
        let search = app.function_search.as_ref().unwrap();
        assert_eq!(search.query, "kjc");
        assert_eq!(search.matches.len(), 1);
        assert_eq!(search.matches[0].0, 1);
        assert_eq!((app.function, app.row), (0, 1));

        let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let text: String = (0..12)
            .flat_map(|row| (0..80).map(move |column| buffer[(column, row)].symbol()))
            .collect();
        assert!(text.contains("Find function"));
        assert!(text.contains("/kjc"));
        assert!(text.contains("kernel.jump_to_console"));
        app.handle_key(key(KeyCode::Enter));
        assert!(app.function_search.is_none());
        assert_eq!((app.function, app.row), (1, 0));
        app.go_back();
        assert_eq!((app.function, app.row), (0, 1));
    }

    #[test]
    fn fuzzy_search_supports_selection_editing_no_matches_and_cancel() {
        let mut app = app();
        app.focus = Focus::Functions;
        app.row = 1;
        app.forward.push((1, 0));
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(key(KeyCode::Char('/')));
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.function_search.as_ref().unwrap().selected, 1);
        app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
        assert_eq!(app.function_search.as_ref().unwrap().selected, 0);
        for character in "qqq".chars() {
            assert!(!app.handle_key(key(KeyCode::Char(character))));
        }
        assert!(app.function_search.as_ref().unwrap().matches.is_empty());
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Up));
        app.handle_key(key(KeyCode::Enter));
        assert!(app.function_search.is_some());
        for _ in 0..3 {
            app.handle_key(key(KeyCode::Backspace));
        }
        assert_eq!(app.function_search.as_ref().unwrap().matches.len(), 2);
        app.handle_key(key(KeyCode::Esc));
        assert!(app.function_search.is_none());
        assert_eq!((app.function, app.row), (0, 1));
        assert_eq!(app.focus, Focus::Functions);
        assert!(app.history.is_empty());
        assert_eq!(app.forward, [(1, 0)]);
    }

    #[test]
    fn address_history_browses_without_moving_and_restores_draft() {
        let mut app = app();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        type_address(&mut app, "unfinished");
        app.handle_key(key(KeyCode::Up));
        assert_eq!(app.address_input.as_deref(), Some("unfinished"));
        app.handle_key(key(KeyCode::Esc));
        for address in ["400004", "0xffff000000001000"] {
            type_address(&mut app, address);
            app.handle_key(key(KeyCode::Enter));
        }
        let place = (app.function, app.row);
        let history = app.history.clone();
        type_address(&mut app, "0x400");
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.address_input.as_deref(), Some("0x400"));
        app.handle_key(key(KeyCode::Up));
        assert_eq!(app.address_input.as_deref(), Some("0xffff000000001000"));
        app.handle_key(key(KeyCode::Up));
        app.handle_key(key(KeyCode::Up));
        assert_eq!(app.address_input.as_deref(), Some("400004"));
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Down));
        assert_eq!(app.address_input.as_deref(), Some("0x400"));
        assert_eq!((app.function, app.row), place);
        assert_eq!(app.history, history);
        app.handle_key(key(KeyCode::Up));
        app.handle_key(key(KeyCode::Up));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!((app.function, app.row), (0, 1));
        app.go_back();
        assert_eq!((app.function, app.row), place);
    }

    #[test]
    fn address_history_deduplicates_and_can_edit_recalled_commands() {
        let mut app = app();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        for address in ["400004", "400004", "   "] {
            type_address(&mut app, address);
            app.handle_key(key(KeyCode::Enter));
        }
        assert_eq!(app.address_commands, ["400004"]);
        type_address(&mut app, "cancelled");
        app.handle_key(key(KeyCode::Esc));
        type_address(&mut app, "");
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        app.handle_key(key(KeyCode::Backspace));
        app.handle_key(key(KeyCode::Char('0')));
        assert_eq!(app.address_input.as_deref(), Some("400000"));
        assert_eq!(app.address_commands, ["400004"]);
        app.handle_key(key(KeyCode::Enter));
        assert_eq!((app.function, app.row), (0, 0));
        assert_eq!(app.address_commands, ["400004", "400000"]);
    }

    #[test]
    fn register_tracking_marks_writes_and_navigates_with_history() {
        use ratatui::{Terminal, backend::TestBackend};

        let mut app = app();
        app.program.functions[0].instructions[0].bytes = vec![0x89, 0xd8]; // mov eax, ebx
        app.program.functions[0].instructions[1].bytes = vec![0x89, 0x07]; // mov [rdi], eax
        app.program.functions[0].instructions.push(Instruction {
            address: 0x400008,
            bytes: vec![0xb4, 1], // mov ah, 1
            mnemonic: "mov".into(),
            operands: "ah, 1".into(),
            target: None,
        });
        app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
        for character in "eax".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.tracked_register.as_deref(), Some("rax"));
        assert!(app.is_register_write(0));
        assert!(!app.is_register_write(1));
        assert!(app.is_register_write(2));

        app.row = 1;
        let mut terminal = Terminal::new(TestBackend::new(60, 8)).unwrap();
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let first: String = (0..60).map(|column| buffer[(column, 1)].symbol()).collect();
        assert!(first.contains("W "), "{first}");
        assert_eq!(buffer[(40, 1)].bg, ratatui::style::Color::Rgb(20, 35, 55));

        app.next_register_write(false);
        assert_eq!(app.row, 2);
        app.next_register_write(false);
        assert_eq!(app.row, 0);
        app.next_register_write(true);
        assert_eq!(app.row, 2);
        app.go_back();
        assert_eq!(app.row, 0);
        app.handle_key(KeyEvent::new(KeyCode::Char('R'), KeyModifiers::NONE));
        assert!(app.tracked_register.is_none());
        assert!(!app.is_register_write(0));
    }

    #[test]
    fn space_highlights_survive_navigation_and_toggle_off() {
        use ratatui::{Terminal, backend::TestBackend, style::Color};

        let mut app = app();
        let space = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE);
        let mut terminal = Terminal::new(TestBackend::new(60, 8)).unwrap();
        app.handle_key(space);
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .unwrap();
        assert_eq!(
            terminal.backend().buffer()[(40, 1)].bg,
            Color::Rgb(85, 65, 25)
        );
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .unwrap();
        assert_eq!(
            terminal.backend().buffer()[(40, 1)].bg,
            Color::Rgb(60, 45, 20)
        );
        app.next_function();
        app.previous_function();
        assert!(app.highlighted_instructions.contains(&0x400000));
        app.handle_key(space);
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .unwrap();
        assert!(!app.highlighted_instructions.contains(&0x400000));
        assert_eq!(
            terminal.backend().buffer()[(40, 1)].bg,
            Color::Rgb(35, 45, 55)
        );
    }

    #[test]
    fn address_prompt_is_visible_in_the_status_line() {
        use ratatui::{Terminal, backend::TestBackend};

        let mut app = app();
        type_address(&mut app, "0x400004");
        let mut terminal = Terminal::new(TestBackend::new(60, 8)).unwrap();
        terminal
            .draw(|frame| crate::ui::draw(frame, &mut app))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let status: String = (0..60).map(|column| buffer[(column, 7)].symbol()).collect();
        assert!(status.starts_with(":0x400004"), "{status}");
    }

    #[test]
    fn address_command_jumps_across_functions_and_preserves_history() {
        let mut app = app();
        app.focus = Focus::Functions;
        type_address(&mut app, "0XFFFF000000001004");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!((app.function, app.row), (1, 1));
        assert_eq!(app.focus, Focus::Disassembly);
        assert!(app.address_input.is_none());
        app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL));
        assert_eq!((app.function, app.row), (0, 0));
        app.handle_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::CONTROL));
        assert_eq!((app.function, app.row), (1, 1));
        type_address(&mut app, "400004");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!((app.function, app.row), (0, 1));
    }

    #[test]
    fn invalid_addresses_do_not_change_location_or_history() {
        let mut app = app();
        app.forward.push((1, 0));
        for text in ["", "0x", "q", "10000000000000000", "400001", "deadbeef"] {
            type_address(&mut app, text);
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            assert_eq!((app.function, app.row), (0, 0));
            assert!(app.history.is_empty());
            assert_eq!(app.forward, [(1, 0)]);
            assert!(
                app.message.starts_with("invalid hex address")
                    || app.message.starts_with("no decoded instruction")
            );
        }
    }

    #[test]
    fn address_input_can_be_edited_or_cancelled_without_triggering_shortcuts() {
        let mut app = app();
        type_address(&mut app, "400004x");
        assert!(!app.show_bytes);
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.row, 1);
        type_address(&mut app, "400000");
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.address_input.is_none());
        assert_eq!(app.row, 1);
    }
}
