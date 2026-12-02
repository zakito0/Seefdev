use anyhow::{Context, Result, bail};

pub const WASM_MAGIC: [u8; 4] = [0x00, 0x61, 0x73, 0x6D];
pub const WASM_VERSION: [u8; 4] = [0x01, 0x00, 0x00, 0x00];

pub const SECTION_TYPE: u8 = 1;
pub const SECTION_FUNCTION: u8 = 3;
pub const SECTION_MEMORY: u8 = 5;
pub const SECTION_EXPORT: u8 = 7;
pub const SECTION_CODE: u8 = 10;

pub const OP_LOOP: u8 = 0x03;
pub const OP_END: u8 = 0x0B;
pub const OP_BR: u8 = 0x0C;
pub const OP_DROP: u8 = 0x1A;
pub const OP_MEMORY_GROW: u8 = 0x40;
pub const OP_I32_CONST: u8 = 0x41;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasmExportInfo {
    pub name: String,
    pub kind: u8,
    pub index: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasmSectionInfo {
    pub id: u8,
    pub payload_len: usize,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WasmModuleInfo {
    pub sections: Vec<WasmSectionInfo>,
    pub function_count: usize,
    pub memory_count: usize,
    pub exports: Vec<WasmExportInfo>,
    pub code_bodies: Vec<Vec<u8>>,
}

pub fn encode_uleb128(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
    out
}

pub fn encode_sleb128(mut value: i64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        let sign_bit = (byte & 0x40) != 0;
        let done = (value == 0 && !sign_bit) || (value == -1 && sign_bit);
        if done {
            out.push(byte);
            break;
        } else {
            out.push(byte | 0x80);
        }
    }
    out
}

pub fn decode_uleb128(bytes: &[u8], offset: &mut usize) -> Result<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        if *offset >= bytes.len() {
            bail!("unexpected EOF decoding ULEB128 at offset {}", *offset);
        }
        let byte = bytes[*offset];
        *offset += 1;
        if shift >= 63 && byte > 0x01 {
            bail!("ULEB128 overflow");
        }
        result |= u64::from(byte & 0x7F) << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
}

fn push_section(module: &mut Vec<u8>, section_id: u8, payload: &[u8]) {
    module.push(section_id);
    module.extend_from_slice(&encode_uleb128(payload.len() as u64));
    module.extend_from_slice(payload);
}

fn push_name(buf: &mut Vec<u8>, name: &str) {
    let bytes = name.as_bytes();
    buf.extend_from_slice(&encode_uleb128(bytes.len() as u64));
    buf.extend_from_slice(bytes);
}

fn build_export_section(exports: &[(&str, u8, u32)]) -> Vec<u8> {
    let mut payload = encode_uleb128(exports.len() as u64);
    for (name, kind, index) in exports {
        push_name(&mut payload, name);
        payload.push(*kind);
        payload.extend_from_slice(&encode_uleb128(u64::from(*index)));
    }
    payload
}

fn build_code_section(bodies: &[Vec<u8>]) -> Vec<u8> {
    let mut payload = encode_uleb128(bodies.len() as u64);
    for body in bodies {
        payload.extend_from_slice(&encode_uleb128(body.len() as u64));
        payload.extend_from_slice(body);
    }
    payload
}

/// Valid minimal WebAssembly 1.0 module with 1-page memory and exported
/// `memory`, `on_command`, `on_event`, and `ping` callbacks.
pub fn valid_plugin_wasm() -> Vec<u8> {
    let mut module = Vec::new();
    module.extend_from_slice(&WASM_MAGIC);
    module.extend_from_slice(&WASM_VERSION);

    // Type section: 0: () -> (), 1: () -> i32
    let type_payload = vec![
        0x02, // 2 types
        0x60, 0x00, 0x00, // () -> ()
        0x60, 0x00, 0x01, 0x7F, // () -> i32
    ];
    push_section(&mut module, SECTION_TYPE, &type_payload);

    // Function section: 3 functions (types 0, 0, 1)
    let func_payload = vec![0x03, 0x00, 0x00, 0x01];
    push_section(&mut module, SECTION_FUNCTION, &func_payload);

    // Memory section: 1 memory, min 1 page (64 KiB)
    let mem_payload = vec![0x01, 0x00, 0x01];
    push_section(&mut module, SECTION_MEMORY, &mem_payload);

    // Export section
    let export_payload = build_export_section(&[
        ("memory", 0x02, 0),
        ("on_command", 0x00, 0),
        ("on_event", 0x00, 1),
        ("ping", 0x00, 2),
    ]);
    push_section(&mut module, SECTION_EXPORT, &export_payload);

    // Code section
    let body_noop = vec![0x00, OP_END];
    let body_ping = vec![0x00, OP_I32_CONST, 0x01, OP_END];
    let code_payload = build_code_section(&[body_noop.clone(), body_noop, body_ping]);
    push_section(&mut module, SECTION_CODE, &code_payload);

    module
}

/// Valid WebAssembly 1.0 module that attempts `i32.const 2048; memory.grow 0`
/// (requesting +128 MiB on top of 1 initial page, exceeding the 64 MiB cap).
pub fn memory_bomb_wasm() -> Vec<u8> {
    let mut module = Vec::new();
    module.extend_from_slice(&WASM_MAGIC);
    module.extend_from_slice(&WASM_VERSION);

    // Type section: 0: () -> i32, 1: () -> ()
    let type_payload = vec![0x02, 0x60, 0x00, 0x01, 0x7F, 0x60, 0x00, 0x00];
    push_section(&mut module, SECTION_TYPE, &type_payload);

    // Function section: func 0 (type 0), func 1 (type 1)
    let func_payload = vec![0x02, 0x00, 0x01];
    push_section(&mut module, SECTION_FUNCTION, &func_payload);

    // Memory section: 1 memory, initial 1 page
    let mem_payload = vec![0x01, 0x00, 0x01];
    push_section(&mut module, SECTION_MEMORY, &mem_payload);

    // Export section
    let export_payload =
        build_export_section(&[("memory", 0x02, 0), ("run", 0x00, 0), ("on_command", 0x00, 1)]);
    push_section(&mut module, SECTION_EXPORT, &export_payload);

    // Code section: i32.const 2048; memory.grow 0; end
    let pages_sleb = encode_sleb128(2048);
    let mut body_run = vec![0x00, OP_I32_CONST];
    body_run.extend_from_slice(&pages_sleb);
    body_run.extend_from_slice(&[OP_MEMORY_GROW, 0x00, OP_END]);

    let mut body_cmd = vec![0x00, OP_I32_CONST];
    body_cmd.extend_from_slice(&pages_sleb);
    body_cmd.extend_from_slice(&[OP_MEMORY_GROW, 0x00, OP_DROP, OP_END]);

    let code_payload = build_code_section(&[body_run, body_cmd]);
    push_section(&mut module, SECTION_CODE, &code_payload);

    module
}

/// Valid WebAssembly 1.0 module containing an infinite loop (`loop br 0 end`)
/// designed to exhaust CPU fuel budgets cleanly.
pub fn fuel_bomb_wasm() -> Vec<u8> {
    let mut module = Vec::new();
    module.extend_from_slice(&WASM_MAGIC);
    module.extend_from_slice(&WASM_VERSION);

    // Type section: 0: () -> ()
    let type_payload = vec![0x01, 0x60, 0x00, 0x00];
    push_section(&mut module, SECTION_TYPE, &type_payload);

    // Function section: 1 func of type 0
    let func_payload = vec![0x01, 0x00];
    push_section(&mut module, SECTION_FUNCTION, &func_payload);

    // Memory section: 1 memory, initial 1 page
    let mem_payload = vec![0x01, 0x00, 0x01];
    push_section(&mut module, SECTION_MEMORY, &mem_payload);

    // Export section
    let export_payload =
        build_export_section(&[("memory", 0x02, 0), ("run", 0x00, 0), ("on_command", 0x00, 0)]);
    push_section(&mut module, SECTION_EXPORT, &export_payload);

    // Code section: loop (void) -> br 0 -> end -> end
    let body_loop = vec![
        0x00, // 0 locals
        OP_LOOP, 0x40, // loop blocktype=empty
        OP_BR, 0x00, // br 0
        OP_END, // end loop
        OP_END, // end func
    ];
    let code_payload = build_code_section(&[body_loop]);
    push_section(&mut module, SECTION_CODE, &code_payload);

    module
}

/// Corrupt WebAssembly fixture with invalid magic header and truncated section.
pub fn corrupt_wasm() -> Vec<u8> {
    vec![0x00, 0x42, 0x41, 0x44, 0x01, 0x00, 0x00, 0x00, 0x01, 0x7F]
}

/// Corrupt WebAssembly fixture with valid magic/version but truncated section length.
pub fn corrupt_section_wasm() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&WASM_MAGIC);
    bytes.extend_from_slice(&WASM_VERSION);
    bytes.push(SECTION_TYPE);
    bytes.push(0x7F); // claims 127 bytes
    bytes.extend_from_slice(&[0x01, 0x60]); // truncated
    bytes
}

/// Parses and validates WebAssembly 1.0 header, section ordering, LEB128 section
/// lengths, export entries, and code body framing.
pub fn validate_wasm_structure(bytes: &[u8]) -> Result<WasmModuleInfo> {
    if bytes.len() < 8 {
        bail!("WASM binary too short ({} bytes)", bytes.len());
    }
    if bytes[0..4] != WASM_MAGIC {
        bail!("invalid WASM magic: {:02X?}", &bytes[0..4]);
    }
    if bytes[4..8] != WASM_VERSION {
        bail!("unsupported WASM version: {:02X?}", &bytes[4..8]);
    }

    let mut offset = 8usize;
    let mut last_known_id = 0u8;
    let mut sections = Vec::new();
    let mut function_count = 0usize;
    let mut memory_count = 0usize;
    let mut exports = Vec::new();
    let mut code_bodies = Vec::new();

    while offset < bytes.len() {
        let id = bytes[offset];
        offset += 1;
        if id != 0 {
            if id <= last_known_id {
                bail!(
                    "WASM section {} out of ascending order (previous {})",
                    id,
                    last_known_id
                );
            }
            last_known_id = id;
        }
        let payload_len = decode_uleb128(bytes, &mut offset)? as usize;
        let end = offset
            .checked_add(payload_len)
            .ok_or_else(|| anyhow::anyhow!("section length overflow"))?;
        if end > bytes.len() {
            bail!(
                "section {} truncated: needs {} bytes, only {} remaining",
                id,
                payload_len,
                bytes.len() - offset
            );
        }
        let payload = bytes[offset..end].to_vec();
        offset = end;

        match id {
            SECTION_FUNCTION => {
                let mut cur = 0usize;
                function_count = decode_uleb128(&payload, &mut cur)? as usize;
            }
            SECTION_MEMORY => {
                let mut cur = 0usize;
                memory_count = decode_uleb128(&payload, &mut cur)? as usize;
            }
            SECTION_EXPORT => {
                let mut cur = 0usize;
                let count = decode_uleb128(&payload, &mut cur)? as usize;
                for _ in 0..count {
                    let name_len = decode_uleb128(&payload, &mut cur)? as usize;
                    let name_end = cur
                        .checked_add(name_len)
                        .ok_or_else(|| anyhow::anyhow!("export name length overflow"))?;
                    if name_end > payload.len() {
                        bail!("truncated export name");
                    }
                    let name = std::str::from_utf8(&payload[cur..name_end])
                        .context("non-UTF8 export name")?
                        .to_string();
                    cur = name_end;
                    if cur >= payload.len() {
                        bail!("truncated export kind");
                    }
                    let kind = payload[cur];
                    cur += 1;
                    let index = decode_uleb128(&payload, &mut cur)? as u32;
                    exports.push(WasmExportInfo { name, kind, index });
                }
            }
            SECTION_CODE => {
                let mut cur = 0usize;
                let count = decode_uleb128(&payload, &mut cur)? as usize;
                for _ in 0..count {
                    let body_len = decode_uleb128(&payload, &mut cur)? as usize;
                    let body_end = cur
                        .checked_add(body_len)
                        .ok_or_else(|| anyhow::anyhow!("code body length overflow"))?;
                    if body_end > payload.len() {
                        bail!("truncated code body");
                    }
                    let body = payload[cur..body_end].to_vec();
                    if body.last().copied() != Some(OP_END) {
                        bail!("code body does not terminate with 0x0B end opcode");
                    }
                    code_bodies.push(body);
                    cur = body_end;
                }
                if cur != payload.len() {
                    bail!("trailing bytes in code section");
                }
            }
            _ => {}
        }

        sections.push(WasmSectionInfo {
            id,
            payload_len,
            payload,
        });
    }

    if function_count != code_bodies.len() {
        bail!(
            "function section count ({}) != code body count ({})",
            function_count,
            code_bodies.len()
        );
    }

    Ok(WasmModuleInfo {
        sections,
        function_count,
        memory_count,
        exports,
        code_bodies,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_valid_plugin_wasm_structure_and_determinism() {
        let a = valid_plugin_wasm();
        let b = valid_plugin_wasm();
        assert_eq!(a, b, "valid_plugin_wasm must be deterministic");

        let info = validate_wasm_structure(&a).expect("valid_plugin_wasm must parse cleanly");
        assert_eq!(info.function_count, 3);
        assert_eq!(info.memory_count, 1);

        let export_names: Vec<&str> = info.exports.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            export_names,
            vec!["memory", "on_command", "on_event", "ping"]
        );
    }

    #[test]
    fn test_memory_bomb_wasm_opcodes_and_sleb128() {
        assert_eq!(encode_sleb128(2048), vec![0x80, 0x10]);

        let bytes = memory_bomb_wasm();
        assert_eq!(bytes, memory_bomb_wasm());

        let info = validate_wasm_structure(&bytes).expect("memory_bomb_wasm must parse cleanly");
        assert_eq!(info.function_count, 2);
        assert_eq!(info.memory_count, 1);
        assert!(info.exports.iter().any(|e| e.name == "run"));
        assert!(info.exports.iter().any(|e| e.name == "on_command"));

        let run_body = &info.code_bodies[0];
        assert_eq!(
            run_body,
            &vec![0x00, OP_I32_CONST, 0x80, 0x10, OP_MEMORY_GROW, 0x00, OP_END]
        );
    }

    #[test]
    fn test_fuel_bomb_wasm_infinite_loop_opcodes() {
        let bytes = fuel_bomb_wasm();
        assert_eq!(bytes, fuel_bomb_wasm());

        let info = validate_wasm_structure(&bytes).expect("fuel_bomb_wasm must parse cleanly");
        assert_eq!(info.function_count, 1);
        assert!(info.exports.iter().any(|e| e.name == "run"));
        assert!(info.exports.iter().any(|e| e.name == "on_command"));
        assert_eq!(
            info.code_bodies[0],
            vec![0x00, OP_LOOP, 0x40, OP_BR, 0x00, OP_END, OP_END]
        );
    }

    #[test]
    fn test_corrupt_wasm_fixtures_fail_validation() {
        let bad_magic = corrupt_wasm();
        let err1 = validate_wasm_structure(&bad_magic).expect_err("bad magic must fail");
        assert!(err1.to_string().contains("invalid WASM magic"));

        let bad_sec = corrupt_section_wasm();
        let err2 = validate_wasm_structure(&bad_sec).expect_err("truncated section must fail");
        assert!(err2.to_string().contains("truncated"));
    }
}
