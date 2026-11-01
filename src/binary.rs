use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use capstone::{
    arch::{arm64, x86},
    prelude::*,
};
use object::{Object, ObjectSection, ObjectSymbol, SymbolKind};

#[derive(Debug, Clone)]
pub struct Instruction {
    pub address: u64,
    pub bytes: Vec<u8>,
    pub mnemonic: String,
    pub operands: String,
    pub target: Option<u64>,
}

impl Instruction {
    pub fn is_call(&self) -> bool {
        self.mnemonic.starts_with("call") || matches!(self.mnemonic.as_str(), "bl" | "blr")
    }

    pub fn is_jump(&self) -> bool {
        self.mnemonic.starts_with('j')
            || self.mnemonic == "b"
            || self.mnemonic.starts_with("b.")
            || matches!(
                self.mnemonic.as_str(),
                "br" | "cbz" | "cbnz" | "tbz" | "tbnz"
            )
    }
}

#[derive(Debug, Clone)]
pub struct Function {
    pub name: String,
    pub address: u64,
    pub size: u64,
    pub instructions: Vec<Instruction>,
    pub address_to_row: HashMap<u64, usize>,
}

pub struct Program {
    pub path: PathBuf,
    pub functions: Vec<Function>,
    pub function_by_address: BTreeMap<u64, usize>,
}

impl Program {
    pub fn load(path: &Path) -> Result<Self> {
        let bytes = fs::read(path)?;
        let file = object::File::parse(bytes.as_slice()).context("not a valid object file")?;
        let capstone = match file.architecture() {
            object::Architecture::X86_64 => Capstone::new()
                .x86()
                .mode(x86::ArchMode::Mode64)
                .detail(false)
                .build()?,
            object::Architecture::I386 => Capstone::new()
                .x86()
                .mode(x86::ArchMode::Mode32)
                .detail(false)
                .build()?,
            object::Architecture::Aarch64 => Capstone::new()
                .arm64()
                .mode(arm64::ArchMode::Arm)
                .detail(false)
                .build()?,
            arch => bail!(
                "unsupported ELF architecture {arch:?}; currently x86, x86-64, and AArch64 are supported"
            ),
        };
        if file.format() != object::BinaryFormat::Elf {
            bail!("input is not an ELF file");
        }

        let mut symbols: Vec<_> = file
            .symbols()
            .chain(file.dynamic_symbols())
            .filter(|s| {
                s.kind() == SymbolKind::Text && s.address() != 0 && s.section_index().is_some()
            })
            .map(|s| {
                (
                    s.address(),
                    s.size(),
                    s.name().unwrap_or("<unknown>").to_owned(),
                    s.section_index().unwrap(),
                )
            })
            .collect();
        symbols.sort_by_key(|s| s.0);
        symbols.dedup_by_key(|s| s.0);

        let mut functions = Vec::new();
        for index in 0..symbols.len() {
            let (address, declared_size, name, section_index) = &symbols[index];
            let section = file.section_by_index(*section_index)?;
            let section_address = section.address();
            let data = section.uncompressed_data()?;
            let offset = address.saturating_sub(section_address) as usize;
            if offset >= data.len() {
                continue;
            }
            let next = symbols
                .get(index + 1)
                .filter(|next| next.3 == *section_index)
                .map(|next| next.0.saturating_sub(*address));
            let size = if *declared_size > 0 {
                *declared_size
            } else {
                next.unwrap_or(0)
            };
            if size == 0 {
                continue;
            }
            let end = offset.saturating_add(size as usize).min(data.len());
            let decoded = capstone.disasm_all(&data[offset..end], *address)?;
            let mut instructions = Vec::with_capacity(decoded.len());
            for instruction in decoded.iter() {
                let mnemonic = instruction.mnemonic().unwrap_or("");
                let operands = instruction.op_str().unwrap_or("");
                let mut decoded = Instruction {
                    address: instruction.address(),
                    bytes: instruction.bytes().to_vec(),
                    mnemonic: mnemonic.to_owned(),
                    operands: operands.to_owned(),
                    target: None,
                };
                if decoded.is_call() || decoded.is_jump() || mnemonic.starts_with("loop") {
                    decoded.target = parse_direct_target(operands);
                }
                instructions.push(decoded);
            }
            let address_to_row = instructions
                .iter()
                .enumerate()
                .map(|(i, insn)| (insn.address, i))
                .collect();
            functions.push(Function {
                name: name.clone(),
                address: *address,
                size,
                instructions,
                address_to_row,
            });
        }
        functions.sort_by_key(|f| f.address);
        let function_by_address = functions
            .iter()
            .enumerate()
            .map(|(i, f)| (f.address, i))
            .collect();
        if functions.is_empty() {
            bail!("no function symbols found (is the ELF fully stripped?)");
        }
        Ok(Self {
            path: path.to_owned(),
            functions,
            function_by_address,
        })
    }

    pub fn function_containing(&self, address: u64) -> Option<usize> {
        let (_, &index) = self.function_by_address.range(..=address).next_back()?;
        let f = &self.functions[index];
        (address < f.address.saturating_add(f.size)).then_some(index)
    }

    pub fn function_label(&self, address: u64) -> Option<(&str, u64)> {
        let index = self.function_containing(address)?;
        let function = &self.functions[index];
        Some((&function.name, address.saturating_sub(function.address)))
    }
}

fn parse_direct_target(operands: &str) -> Option<u64> {
    let operand = operands.rsplit(',').next()?.trim().trim_start_matches('#');
    let operand = operand
        .strip_prefix("0x")
        .or_else(|| operand.strip_prefix("0X"))?;
    u64::from_str_radix(operand, 16).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_x86_and_arm_direct_targets() {
        assert_eq!(parse_direct_target("0x401000"), Some(0x401000));
        assert_eq!(parse_direct_target("x0, #0x401000"), Some(0x401000));
        assert_eq!(parse_direct_target("x0"), None);
    }
}
