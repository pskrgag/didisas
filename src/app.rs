use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    fs,
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
    thread,
};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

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
    pub focus: Focus,
    pub history: Vec<(usize, usize)>,
    pub forward: Vec<(usize, usize)>,
    pub message: String,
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
            focus: Focus::Disassembly,
            history: Vec::new(),
            forward: Vec::new(),
            message:
                "j/k move  Enter follow  Ctrl-o/i history  F/B function  x bytes  Tab focus  q quit"
                    .into(),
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
        if key.code == KeyCode::Char('q')
            || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
        {
            return true;
        }
        match key.code {
            KeyCode::Tab => {
                self.focus = if self.focus == Focus::Functions {
                    Focus::Disassembly
                } else {
                    Focus::Functions
                }
            }
            KeyCode::Char('x') => self.show_bytes = !self.show_bytes,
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
