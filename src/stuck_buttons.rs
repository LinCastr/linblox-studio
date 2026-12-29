//! Releases mouse buttons that Wine still believes are held.
//!
//! If Studio dies during a drag while another program keeps the Wine session alive, Wine never
//! hears about the release. The next Studio then ignores clicks, "Sign in" included. Only a program
//! inside that session can release the button and Wine ships none, so a tiny one is written here.

const LEFT_UP: u32 = 0x04;
const RIGHT_UP: u32 = 0x10;
const MIDDLE_UP: u32 = 0x40;

/// A button can only be stuck in a session that outlived Studio. With Studio open, the user may
/// really be holding one.
pub fn may_be_stuck(wine_running: bool, studio_open: bool) -> bool {
    wine_running && !studio_open
}

/// A Windows program that calls `mouse_event(buttons up)` and exits, without opening a window.
pub fn release_program() -> Vec<u8> {
    const SECTION: u32 = 0x1000;
    const IMPORTS: u32 = 0x40;
    const MOUSE_EVENT: u32 = 0x80;
    const EXIT_PROCESS: u32 = 0x90;

    let mut code = Vec::new();
    code.extend([0x48, 0x83, 0xec, 0x38]); // sub rsp, 0x38
    code.push(0xb9); // mov ecx, buttons
    code.extend((LEFT_UP | RIGHT_UP | MIDDLE_UP).to_le_bytes());
    code.extend([0x31, 0xd2, 0x45, 0x31, 0xc0, 0x45, 0x31, 0xc9]); // xor edx, edx; r8d; r9d
    code.extend([0x48, 0xc7, 0x44, 0x24, 0x20, 0, 0, 0, 0]); // mov qword [rsp+0x20], 0
    call(&mut code, MOUSE_EVENT);
    code.extend([0x31, 0xc9]); // xor ecx, ecx
    call(&mut code, EXIT_PROCESS);

    let mut section = vec![0; 0x200];
    put(&mut section, 0, &code);
    // Import table: one entry per DLL (its name and where the function address goes).
    for (entry, dll, function) in [(0, 0xc0, MOUSE_EVENT), (1, 0xd0, EXIT_PROCESS)] {
        let at = (IMPORTS + entry * 20) as usize;
        put(&mut section, at + 12, &(SECTION + dll).to_le_bytes());
        put(&mut section, at + 16, &(SECTION + function).to_le_bytes());
    }
    put(&mut section, 0x80, &(SECTION + 0xa0).to_le_bytes());
    put(&mut section, 0x90, &(SECTION + 0xb0).to_le_bytes());
    put(&mut section, 0xa2, b"mouse_event");
    put(&mut section, 0xb2, b"ExitProcess");
    put(&mut section, 0xc0, b"user32.dll");
    put(&mut section, 0xd0, b"kernel32.dll");

    let mut file = vec![0; 0x200];
    put(&mut file, 0, b"MZ");
    put(&mut file, 0x3c, &0x40u32.to_le_bytes());
    put(&mut file, 0x40, b"PE\0\0");
    put(&mut file, 0x44, &0x8664u16.to_le_bytes()); // x86-64
    put(&mut file, 0x46, &1u16.to_le_bytes()); // sections
    put(&mut file, 0x54, &0xf0u16.to_le_bytes()); // optional header size
    put(&mut file, 0x56, &0x22u16.to_le_bytes()); // executable
    const OPTIONAL: usize = 0x58;
    put(&mut file, OPTIONAL, &0x20bu16.to_le_bytes()); // 64-bit
    for (offset, value) in [
        (4, 0x200),        // code size
        (16, SECTION),     // entry point
        (20, SECTION),     // code start
        (32, SECTION),     // section alignment
        (36, 0x200),       // file alignment
        (40, 6),           // Windows version
        (48, 6),           // subsystem version
        (56, 2 * SECTION), // image size
        (60, 0x200),       // headers size
        (72, 0x10_0000),   // stack reserve
        (80, 0x1000),      // stack commit
        (88, 0x10_0000),   // heap reserve
        (96, 0x1000),      // heap commit
        (108, 16),         // data directories
        (120, SECTION + IMPORTS),
        (124, 60),
    ] {
        put(&mut file, OPTIONAL + offset, &u32::to_le_bytes(value));
    }
    put(&mut file, OPTIONAL + 24, &0x1_4000_0000u64.to_le_bytes()); // image base
    put(&mut file, OPTIONAL + 68, &2u16.to_le_bytes()); // no console
    put(&mut file, OPTIONAL + 70, &0x100u16.to_le_bytes()); // data is never executed

    const HEADER: usize = OPTIONAL + 0xf0;
    put(&mut file, HEADER, b".text");
    for (offset, value) in [
        (8, 0x200),        // size in memory
        (12, SECTION),     // address
        (16, 0x200),       // size in the file
        (20, 0x200),       // place in the file
        (36, 0xe000_0020), // code, readable and writable (Wine fills in the imports)
    ] {
        put(&mut file, HEADER + offset, &u32::to_le_bytes(value));
    }

    file.extend(section);
    file
}

/// `call [target]`, where `target` is an offset in the same section.
fn call(code: &mut Vec<u8>, target: u32) {
    code.extend([0xff, 0x15]);
    let next = code.len() as u32 + 4;
    code.extend((target - next).to_le_bytes());
}

fn put(bytes: &mut [u8], at: usize, value: &[u8]) {
    bytes[at..at + value.len()].copy_from_slice(value);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_are_released_only_in_a_session_that_outlived_studio() {
        assert!(may_be_stuck(true, false));
        assert!(!may_be_stuck(true, true), "the user may be dragging");
        assert!(!may_be_stuck(false, false), "a new session starts clean");
    }

    #[test]
    fn the_release_program_is_a_whole_windows_file() {
        let file = release_program();
        assert_eq!(file.len(), 0x400);
        assert_eq!(&file[..2], b"MZ");
        assert_eq!(&file[0x40..0x44], b"PE\0\0");
        // The calls must reach the two import slots.
        let slot = |call: usize| {
            let at = 0x200 + call + 2;
            let distance = u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
            call as u32 + 6 + distance
        };
        assert_eq!(slot(26), 0x80);
        assert_eq!(slot(34), 0x90);
    }
}
