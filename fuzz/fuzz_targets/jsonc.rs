#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(s) = std::str::from_utf8(data) {
        if let Ok(out) = fjson::to_jsonc(s) {
            assert_eq!(fjson::to_jsonc(&out), Ok(out.clone()));
            assert_eq!(fjson::to_json_compact(&out), fjson::to_json_compact(s));
        }
    }
});
