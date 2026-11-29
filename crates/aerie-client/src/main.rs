//! Desktop entry point (for development and testing). On Android the library's
//! `android_main` is the entry point and this binary is empty.

#[cfg(not(target_os = "android"))]
fn main() {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or("aerie_client=info"),
    )
    .init();
    let cfg = match aerie_client::Config::parse(std::env::args().skip(1)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e:#}");
            std::process::exit(2);
        }
    };
    if let Err(e) = aerie_client::run(cfg) {
        eprintln!("aerie-client: {e:#}");
        std::process::exit(1);
    }
}

#[cfg(target_os = "android")]
fn main() {}
