use std::{
    collections::{BTreeMap, HashMap, HashSet},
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
    pub architecture: object::Architecture,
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
            architecture: file.architecture(),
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

// The safe Capstone wrapper does not expose cs_regs_access (needed for ARM64
// explicit destinations). Keep the C API and its allocations inside this helper.
pub fn register_writes(
    function: &Function,
    architecture: object::Architecture,
) -> Result<Vec<HashSet<String>>> {
    use capstone_sys::*;
    use std::ffi::CStr;

    struct Engine(csh);
    impl Drop for Engine {
        fn drop(&mut self) {
            // SAFETY: this is the sole owner of the handle returned by cs_open.
            unsafe {
                cs_close(&mut self.0);
            }
        }
    }
    struct Decoded(*mut cs_insn, usize);
    impl Drop for Decoded {
        fn drop(&mut self) {
            // SAFETY: pointer and count come from cs_disasm and are freed once.
            unsafe {
                cs_free(self.0, self.1);
            }
        }
    }

    let (arch, mode) = match architecture {
        object::Architecture::X86_64 => (cs_arch::CS_ARCH_X86, cs_mode::CS_MODE_64),
        object::Architecture::I386 => (cs_arch::CS_ARCH_X86, cs_mode::CS_MODE_32),
        object::Architecture::Aarch64 => (cs_arch::CS_ARCH_ARM64, cs_mode::CS_MODE_ARM),
        _ => bail!("unsupported register analysis architecture"),
    };
    let mut handle = 0;
    // SAFETY: the output pointer is valid and arch/mode are supported constants.
    if unsafe { cs_open(arch, mode, &mut handle) } != cs_err::CS_ERR_OK {
        bail!("could not initialize register analysis");
    }
    let engine = Engine(handle);
    // SAFETY: engine owns an open handle; DETAIL accepts CS_OPT_ON.
    if unsafe {
        cs_option(
            engine.0,
            cs_opt_type::CS_OPT_DETAIL,
            cs_opt_value::CS_OPT_ON as usize,
        )
    } != cs_err::CS_ERR_OK
    {
        bail!("could not enable register details");
    }
    let mut writes = Vec::with_capacity(function.instructions.len());
    for instruction in &function.instructions {
        let mut pointer = std::ptr::null_mut();
        // SAFETY: input slice and output pointer are valid for this call.
        let count = unsafe {
            cs_disasm(
                engine.0,
                instruction.bytes.as_ptr(),
                instruction.bytes.len(),
                instruction.address,
                1,
                &mut pointer,
            )
        };
        if count == 0 {
            bail!(
                "register analysis could not decode {:#x}",
                instruction.address
            );
        }
        let decoded = Decoded(pointer, count);
        let mut read = [0u16; 64];
        let mut written = [0u16; 64];
        let mut read_count = 0;
        let mut written_count = 0;
        // SAFETY: decoded owns a valid detailed instruction; arrays have the
        // 64 entries required by Capstone's cs_regs typedef.
        if unsafe {
            cs_regs_access(
                engine.0,
                decoded.0,
                read.as_mut_ptr(),
                &mut read_count,
                written.as_mut_ptr(),
                &mut written_count,
            )
        } != cs_err::CS_ERR_OK
        {
            bail!(
                "register access information unavailable at {:#x}",
                instruction.address
            );
        }
        let mut families = HashSet::new();
        for register in written.iter().take(written_count as usize) {
            // SAFETY: engine is live and register was returned by cs_regs_access.
            let name = unsafe { cs_reg_name(engine.0, u32::from(*register)) };
            if !name.is_null() {
                // SAFETY: Capstone returns a null-terminated name valid until cs_close.
                let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
                if let Some(family) = register_family(&name, architecture) {
                    families.insert(family);
                }
            }
        }
        if architecture == object::Architecture::Aarch64 {
            // Capstone 5 marks operand 0 as written on pre/post-indexed stores.
            // Ordinary stores can only write their addressing base, never their data registers.
            // SAFETY: cs_disasm initialized these null-terminated instruction strings.
            let mnemonic =
                unsafe { CStr::from_ptr((*decoded.0).mnemonic.as_ptr()) }.to_string_lossy();
            if ["str", "stur", "stp", "stnp", "stlr", "stllr", "sttr"]
                .iter()
                .any(|prefix| mnemonic.starts_with(prefix))
            {
                // SAFETY: same decoded allocation and string invariant as above.
                let operands =
                    unsafe { CStr::from_ptr((*decoded.0).op_str.as_ptr()) }.to_string_lossy();
                let base = operands
                    .split_once('[')
                    .and_then(|(_, rest)| rest.split([',', ']']).next())
                    .and_then(|name| register_family(name, architecture));
                families.retain(|register| Some(register) == base.as_ref());
            }
        }
        writes.push(families);
    }
    Ok(writes)
}

/// Registers sharing storage map to one family; a partial write counts as a write.
pub fn register_family(name: &str, architecture: object::Architecture) -> Option<String> {
    let name = name.trim().trim_start_matches('%').to_ascii_lowercase();
    if architecture == object::Architecture::Aarch64 {
        let alias = match name.as_str() {
            "sp" | "wsp" => Some("sp"),
            "fp" => Some("x29"),
            "lr" => Some("x30"),
            "nzcv" => Some("nzcv"),
            _ => None,
        };
        if let Some(alias) = alias {
            return Some(alias.into());
        }
        for prefix in ["x", "w", "v", "q", "d", "s", "h", "b"] {
            if let Some(number) = name.strip_prefix(prefix).and_then(|n| n.parse::<u8>().ok()) {
                let general = matches!(prefix, "x" | "w");
                if number <= if general { 30 } else { 31 } {
                    return Some(format!("{}{number}", if general { "x" } else { "v" }));
                }
            }
        }
        return None;
    }
    for family in [
        &["rax", "eax", "ax", "al", "ah"][..],
        &["rbx", "ebx", "bx", "bl", "bh"],
        &["rcx", "ecx", "cx", "cl", "ch"],
        &["rdx", "edx", "dx", "dl", "dh"],
        &["rsi", "esi", "si", "sil"],
        &["rdi", "edi", "di", "dil"],
        &["rbp", "ebp", "bp", "bpl"],
        &["rsp", "esp", "sp", "spl"],
        &["rip", "eip", "ip"],
        &["rflags", "eflags", "flags"],
    ] {
        if family.contains(&name.as_str()) {
            return Some(family[0].into());
        }
    }
    if let Some(number) = name
        .strip_prefix('r')
        .and_then(|n| n.trim_end_matches(['b', 'w', 'd']).parse::<u8>().ok())
        && (8..=15).contains(&number)
    {
        return Some(format!("r{number}"));
    }
    for prefix in ["xmm", "ymm", "zmm", "mm", "k", "cr", "dr"] {
        if let Some(number) = name.strip_prefix(prefix).and_then(|n| n.parse::<u8>().ok()) {
            let max = match prefix {
                "mm" | "k" => 7,
                "cr" | "dr" => 15,
                _ => 31,
            };
            if number <= max {
                return Some(format!(
                    "{}{number}",
                    if matches!(prefix, "xmm" | "ymm" | "zmm") {
                        "zmm"
                    } else {
                        prefix
                    }
                ));
            }
        }
    }
    None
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

    fn function_with_bytes(bytes: &[&[u8]]) -> Function {
        let mut address = 0x1000;
        let instructions = bytes
            .iter()
            .map(|bytes| {
                let instruction = Instruction {
                    address,
                    bytes: bytes.to_vec(),
                    mnemonic: String::new(),
                    operands: String::new(),
                    target: None,
                };
                address += bytes.len() as u64;
                instruction
            })
            .collect();
        Function {
            name: "test".into(),
            address: 0x1000,
            size: address - 0x1000,
            instructions,
            address_to_row: HashMap::new(),
        }
    }

    #[test]
    fn x86_tracks_explicit_and_implicit_writes_but_not_memory_base_registers() {
        let function = function_with_bytes(&[
            &[0x89, 0x07],       // mov [rdi], eax
            &[0x8b, 0x07],       // mov eax, [rdi]
            &[0x39, 0xc0],       // cmp eax, eax
            &[0x48, 0xf7, 0xe1], // mul rcx: implicit rax/rdx writes
            &[0x50],             // push rax: implicit rsp write
            &[0xe8, 0, 0, 0, 0], // call: no inferred callee clobbers
        ]);
        let writes = register_writes(&function, object::Architecture::X86_64).unwrap();
        assert!(writes[0].is_empty());
        assert!(writes[1].contains("rax"));
        assert!(!writes[1].contains("rdi"));
        assert!(!writes[2].contains("rax"));
        assert!(writes[2].contains("rflags"));
        assert!(writes[3].contains("rax") && writes[3].contains("rdx"));
        assert!(writes[4].contains("rsp") && !writes[4].contains("rax"));
        assert!(!writes[5].contains("rax"));
    }

    #[test]
    fn arm64_tracks_destinations_link_register_and_base_writeback() {
        let function = function_with_bytes(&[
            &[0xe0, 0x03, 0x01, 0xaa], // mov x0, x1
            &[0x20, 0x00, 0x00, 0xf9], // str x0, [x1]
            &[0x20, 0x8c, 0x00, 0xf8], // str x0, [x1, #8]!
            &[0xe0, 0x07, 0xc1, 0xa8], // ldp x0, x1, [sp], #16
            &[0x00, 0x00, 0x00, 0x94], // bl: implicit x30 write
            &[0x20, 0x04, 0x00, 0x11], // add w0, w1, #1
        ]);
        let writes = register_writes(&function, object::Architecture::Aarch64).unwrap();
        assert!(writes[0].contains("x0") && !writes[0].contains("x1"));
        assert!(writes[1].is_empty());
        assert!(
            writes[2].contains("x1") && !writes[2].contains("x0"),
            "{writes:?}"
        );
        assert!(writes[3].contains("x0") && writes[3].contains("x1") && writes[3].contains("sp"));
        assert!(writes[4].contains("x30"));
        assert!(writes[5].contains("x0") && !writes[5].contains("x1"));
    }

    #[test]
    fn register_aliases_share_storage() {
        let x86 = object::Architecture::X86_64;
        let arm = object::Architecture::Aarch64;
        for alias in ["rax", "EAX", "%ax", "al", "ah"] {
            assert_eq!(register_family(alias, x86).as_deref(), Some("rax"));
        }
        assert_eq!(register_family("ymm0", x86), register_family("xmm0", x86));
        assert_eq!(register_family("w14", arm), register_family("x14", arm));
        assert_eq!(register_family("lr", arm).as_deref(), Some("x30"));
        assert_eq!(register_family("q0", arm), register_family("v0", arm));
        assert!(register_family("xzr", arm).is_none());
        assert!(register_family("invalid", x86).is_none());
    }

    #[test]
    fn parses_x86_and_arm_direct_targets() {
        assert_eq!(parse_direct_target("0x401000"), Some(0x401000));
        assert_eq!(parse_direct_target("x0, #0x401000"), Some(0x401000));
        assert_eq!(parse_direct_target("x0"), None);
    }
}
