//! `aerie-loader inspect FILE`: what a Mach-O image is made of.
//! `aerie-loader imports FILE`: its imports, one `dylib symbol` a line.
//! `aerie-loader exports FILE`: the names it defines, with their offsets.
//! `aerie-loader run FILE [ARGS]`: maps it and starts it (arm64 only);
//! every import still stops it with its name.

use std::collections::BTreeMap;

use aerie_loader::fixups::{Fixup, Fixups};
use aerie_loader::macho::Image;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (Some(cmd), Some(path)) = (args.get(1), args.get(2)) else {
        eprintln!("usage: aerie-loader inspect|imports|exports|run FILE");
        std::process::exit(2);
    };
    let data = std::fs::read(path).unwrap_or_else(|e| fail(&format!("{path}: {e}")));
    let data = aerie_loader::macho::arm64_slice(&data).unwrap_or_else(|e| fail(&e.0));
    let img = Image::parse(data).unwrap_or_else(|e| fail(&e.0));
    let fx = Fixups::read(&img).unwrap_or_else(|e| fail(&e.0));
    match cmd.as_str() {
        "inspect" => inspect(&img, &fx),
        "imports" => {
            for (lib, i) in fx.by_dylib(&img) {
                println!("{lib} {}{}", i.name, if i.weak { " (weak)" } else { "" });
            }
        }
        "exports" => {
            let e = aerie_loader::opcodes::image_exports(&img).unwrap_or_else(|e| fail(&e.0));
            for (name, what) in e {
                match what {
                    aerie_loader::opcodes::Export::Here(a) => println!("{a:#010x} {name}"),
                    aerie_loader::opcodes::Export::Reexport { ordinal, name: to } => {
                        println!("reexport {ordinal} {name} {to}")
                    }
                }
            }
        }
        "run" => run(Box::leak(data.to_vec().into_boxed_slice()), &args[2..]),
        _ => fail("unknown command"),
    }
}

fn fail(msg: &str) -> ! {
    eprintln!("aerie-loader: {msg}");
    std::process::exit(1);
}

fn inspect(img: &Image, fx: &Fixups) {
    println!(
        "type {} flags {:#x} base {:#x} span {:#x}",
        img.filetype,
        img.flags,
        img.base(),
        img.span()
    );
    if let Some(id) = &img.id {
        println!("id {id}");
    }
    if let Some(e) = img.entry {
        println!("entry __TEXT+{e:#x} stack {:#x}", img.stack_size);
    }
    for s in &img.segments {
        println!(
            "segment {:<16} vm {:#012x}+{:#x} file {:#x}+{:#x} prot {}",
            s.name, s.vmaddr, s.vmsize, s.fileoff, s.filesize, s.initprot
        );
    }
    for (k, d) in img.dylibs.iter().enumerate() {
        println!("dylib {} {:?} {}", k + 1, d.kind, d.path);
    }
    let (mut rebases, mut binds, mut outside) = (0, 0, 0);
    for f in &fx.fixups {
        match f {
            Fixup::Rebase { target, .. } => {
                rebases += 1;
                if *target >= img.span() {
                    outside += 1;
                }
            }
            Fixup::Bind { .. } => binds += 1,
        }
    }
    let mut per: BTreeMap<&str, usize> = BTreeMap::new();
    for (lib, _) in fx.by_dylib(img) {
        *per.entry(lib).or_default() += 1;
    }
    println!(
        "fixups: {} imports, {rebases} rebases, {binds} binds, formats {:?}",
        fx.imports.len(),
        fx.formats
    );
    if outside > 0 {
        println!("warning: {outside} rebases point outside the image");
    }
    for (lib, n) in per {
        println!("  {n:5} from {lib}");
    }
    if img.dyld_info.is_some() {
        println!("fixups read from the old-style opcode streams");
    }
}

#[cfg(target_arch = "aarch64")]
fn run(data: &'static [u8], args: &[String]) {
    let path = std::fs::canonicalize(&args[0])
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| args[0].clone());
    let main = aerie_loader::darwin::image::load(data, &path, true).unwrap_or_else(|e| fail(&e));
    let Some(entry) = main.entry else {
        fail("no entry point")
    };
    eprintln!("{} initializers; entry {entry:#x}", main.inits.len());
    start(entry, main.inits, args);
}

#[cfg(not(target_arch = "aarch64"))]
fn run(_data: &'static [u8], _args: &[String]) {
    eprintln!("running needs an arm64 machine (or qemu-aarch64)");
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
fn start(entry: u64, inits: Vec<u64>, args: &[String]) {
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
    let code = t.join().unwrap_or(101);
    std::process::exit(code);
}
