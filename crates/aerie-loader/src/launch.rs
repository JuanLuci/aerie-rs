//! Starting a client image: map it, run its initializers and its `main`
//! on a big thread, as dyld would. Used by the `aerie-loader run` command
//! and by the Android app's entry (`SDL_main`).

/// Maps the Mach-O at `args[0]` and runs it with `args`; returns its exit
/// code (or an error before it starts).
pub fn run_file(args: &[String]) -> Result<i32, String> {
    let data = std::fs::read(&args[0]).map_err(|e| format!("{}: {e}", args[0]))?;
    let data = crate::macho::arm64_slice(&data).map_err(|e| e.0)?;
    run(Box::leak(data.to_vec().into_boxed_slice()), args)
}

#[cfg(target_arch = "aarch64")]
pub fn run(data: &'static [u8], args: &[String]) -> Result<i32, String> {
    let path = std::fs::canonicalize(&args[0])
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| args[0].clone());
    let main = crate::darwin::image::load(data, &path, true)?;
    let Some(entry) = main.entry else {
        return Err("no entry point".into());
    };
    eprintln!("{} initializers; entry {entry:#x}", main.inits.len());
    Ok(start(entry, main.inits, args))
}

#[cfg(not(target_arch = "aarch64"))]
pub fn run(_data: &'static [u8], _args: &[String]) -> Result<i32, String> {
    Err("running needs an arm64 machine (or qemu-aarch64)".into())
}

/// `AERIE_WATCHDOG=N`: every N seconds each thread says where it is (a
/// real-time signal Darwin has no number for, so the client never uses it).
#[cfg(target_arch = "aarch64")]
fn watchdog() {
    let Some(secs) = std::env::var("AERIE_WATCHDOG")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    else {
        return;
    };
    extern "C" fn report(_: i32, _: *mut libc::siginfo_t, uc: *mut libc::c_void) {
        let mc = unsafe { &(*(uc as *const libc::ucontext_t)).uc_mcontext };
        let tid = unsafe { libc::gettid() };
        let mut line = format!(
            "[watchdog] thread {tid}: pc {:#x} lr {:#x}",
            mc.pc, mc.regs[30]
        );
        // The frame-pointer chain: (previous fp, return address) pairs.
        let mut fp = mc.regs[29];
        for _ in 0..16 {
            if fp == 0 || fp % 8 != 0 || fp < mc.sp {
                break;
            }
            let (next, ret) = unsafe { (*(fp as *const u64), *((fp + 8) as *const u64)) };
            line.push_str(&format!(" <- {ret:#x}"));
            if next <= fp {
                break;
            }
            fp = next;
        }
        eprintln!("{line}");
    }
    let sig = libc::SIGRTMIN() + 5;
    unsafe {
        let mut a: libc::sigaction = std::mem::zeroed();
        a.sa_sigaction = report as *const () as usize;
        a.sa_flags = libc::SA_SIGINFO | libc::SA_RESTART;
        libc::sigaction(sig, &a, std::ptr::null_mut());
    }
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            let me = unsafe { libc::gettid() };
            let pid = std::process::id() as i32;
            if let Ok(tasks) = std::fs::read_dir("/proc/self/task") {
                for t in tasks.flatten() {
                    if let Ok(tid) = t.file_name().to_string_lossy().parse::<i32>() {
                        if tid != me {
                            unsafe { libc::syscall(libc::SYS_tgkill, pid, tid, sig) };
                        }
                    }
                }
            }
        }
    });
}

#[cfg(target_arch = "aarch64")]
fn start(entry: u64, inits: Vec<u64>, args: &[String]) -> i32 {
    use std::ffi::CString;
    let owned: Vec<CString> = args
        .iter()
        .map(|a| CString::new(a.as_str()).unwrap())
        .collect();
    let mut argv: Vec<*const libc::c_char> = owned.iter().map(|c| c.as_ptr()).collect();
    argv.push(std::ptr::null());
    // The loader's own environment, as the client's, with .NET's invariant
    // globalization: no ICU to load (tens of megabytes of data a phone
    // does not need; the game carries its own translations).
    let mut vars: Vec<(String, String)> = std::env::vars().collect();
    if !vars
        .iter()
        .any(|(k, _)| k == "DOTNET_SYSTEM_GLOBALIZATION_INVARIANT")
    {
        vars.push(("DOTNET_SYSTEM_GLOBALIZATION_INVARIANT".into(), "1".into()));
        // The client's getenv is the host's: it reads this process's own.
        // Set before any other thread exists.
        unsafe { std::env::set_var("DOTNET_SYSTEM_GLOBALIZATION_INVARIANT", "1") };
    }
    let env: Vec<CString> = vars
        .into_iter()
        .filter_map(|(k, v)| CString::new(format!("{k}={v}")).ok())
        .collect();
    let mut envp: Vec<*const libc::c_char> = env.iter().map(|c| c.as_ptr()).collect();
    envp.push(std::ptr::null());
    let exe = CString::new(format!("executable_path={}", args[0])).unwrap();
    let apple: [*const libc::c_char; 2] = [exe.as_ptr(), std::ptr::null()];
    let argc = owned.len() as i32;
    let (argv, envp, apple) = (
        argv.as_ptr() as u64,
        envp.as_ptr() as u64,
        apple.as_ptr() as u64,
    );
    // A big stack, as the main thread has on macOS (8 MB).
    std::mem::forget((owned, env, exe));
    watchdog();
    let t = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || {
            // dyld runs each initializer with the program's arguments first.
            for i in inits {
                let f: extern "C" fn(i32, u64, u64, u64) =
                    unsafe { std::mem::transmute(i as usize) };
                f(argc, argv, envp, apple);
            }
            let main: extern "C" fn(i32, u64, u64, u64) -> i32 =
                unsafe { std::mem::transmute(entry as usize) };
            main(argc, argv, envp, apple)
        })
        .unwrap();
    t.join().unwrap_or(101)
}
