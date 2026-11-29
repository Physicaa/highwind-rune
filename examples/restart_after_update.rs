//! Native test entry point for `scripts/restart-after-update-x11.py`.

#[cfg(all(feature = "ui", target_os = "linux"))]
#[path = "../src/app/mod.rs"]
// This entry point stops at the restart path instead of running the installer or re-exec.
#[allow(dead_code, unused_imports)]
mod app;

#[cfg(all(feature = "ui", target_os = "linux"))]
fn main() -> anyhow::Result<()> {
    use rex_rune::{
        connection::Options,
        update::pacman::{CLIENT, Outcome},
    };

    let options = Options::from_command_line();
    anyhow::ensure!(
        options.config.is_some() && options.endpoint.is_some(),
        "run through scripts/restart-after-update-x11.py"
    );
    rex_rune::platform::init();
    let restart = app::run(options, None, |workspace| {
        workspace.finish_pacman_update(Outcome::Installed);
        workspace.open_updates_settings();
    })?;
    anyhow::ensure!(restart.as_deref() == Some(std::path::Path::new(CLIENT)));
    println!("app::run returned the restart binary");
    Ok(())
}

#[cfg(not(all(feature = "ui", target_os = "linux")))]
fn main() {}
