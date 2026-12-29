//! Inspect a device request on the host without opening a socket.

// region: call
use monobank::personal::calls;

fn main() -> monobank::Result<()> {
    let rates = calls::rates()?;
    println!("{}", rates.request().method());
    Ok(())
}
// endregion
