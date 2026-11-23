mod app;
mod binary;
mod search;
mod source;
mod ui;

use std::{io, path::PathBuf, time::Duration};

use anyhow::{Context, Result};
use clap::Parser;
use crossterm::{
    event::{self, Event},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use ratatui::Terminal;

use crate::{app::App, binary::Program};

#[derive(Parser)]
#[command(version, about = "A Linux ELF disassembler with Vim-shaped controls")]
struct Args {
    /// ELF executable, shared object, or object file
    binary: PathBuf,
    /// Function to select initially (substring match)
    #[arg(short, long)]
    function: Option<String>,
}

fn main() -> Result<()> {
    let args = Args::parse();
    let program = Program::load(&args.binary)
        .with_context(|| format!("failed to open {}", args.binary.display()))?;
    let mut app = App::new(program);
    if let Some(name) = args.function {
        app.select_matching_function(&name);
    }
    run(&mut app)
}

fn run(app: &mut App) -> Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = ratatui::backend::CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let result = (|| -> Result<()> {
        loop {
            terminal.draw(|frame| ui::draw(frame, app))?;
            if event::poll(Duration::from_millis(250))?
                && let Event::Key(key) = event::read()?
                && app.handle_key(key)
            {
                break;
            }
        }
        Ok(())
    })();

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    result
}
