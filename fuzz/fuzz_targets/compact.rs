#![no_main]

#[cfg(not(feature = "exec"))]
use kagari_syntax_fuzz::compact;
#[cfg(feature = "exec")]
use kagari_syntax_fuzz::{execution, record_reached};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    #[cfg(not(feature = "exec"))]
    compact::check_input(data);
    #[cfg(feature = "exec")]
    {
        let mut completed = false;
        let result = execution::check_compact(data, |event| {
            completed |= event["stage"] == "execute"
                && event["route"] == "jit"
                && event["status"] == "completed"
                && event["detail"]["jit"].as_u64().is_some_and(|n| n > 0);
        });
        if completed && result.is_some_and(|vm| vm.events["vm"].as_u64().is_some_and(|n| n > 0)) {
            record_reached("compact");
        }
    }
});
