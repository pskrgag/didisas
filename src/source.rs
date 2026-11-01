use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLocation {
    pub file: PathBuf,
    pub line: u32,
}

pub fn location(path: &Path, address: u64) -> Option<SourceLocation> {
    let output = Command::new("addr2line")
        .arg("-e")
        .arg(path)
        .arg(format!("{address:#x}"))
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_location(String::from_utf8_lossy(&output.stdout).trim())
}

fn parse_location(text: &str) -> Option<SourceLocation> {
    let (file, line) = text.rsplit_once(':')?;
    let line = line.parse().ok()?;
    if file == "??" || line == 0 {
        return None;
    }
    Some(SourceLocation {
        file: PathBuf::from(file),
        line,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_paths_with_colons_from_the_right() {
        assert_eq!(
            parse_location("src/main.rs:42"),
            Some(SourceLocation {
                file: "src/main.rs".into(),
                line: 42
            })
        );
        assert!(parse_location("??:0").is_none());
    }
}
