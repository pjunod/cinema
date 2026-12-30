//! Run on small lab clips with dts-core-proof source.dts mux.mp4.
//! Extract first with dts-core-proof --extract source.dts > core.dts.
//! Use an isolated core file and mux with -use_editlist 0.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().collect();
    if let [_, flag, path] = args.as_slice() {
        if flag == "--extract" {
            use std::io::{IsTerminal, Write};
            if std::io::stdout().is_terminal() {
                return Err("redirect raw core bytes to a file".into());
            }
            let (_, core) = plurx_core::fmp4::dts_core::extract(&std::fs::read(path)?)?;
            std::io::stdout().lock().write_all(&core)?;
            return Ok(());
        }
    }
    if let [_, flag, source, packets, index, base] = args.as_slice() {
        if flag == "--source" {
            let channels = plurx_core::fmp4::dts_core::verify_source(
                &std::fs::read(source)?,
                &std::fs::read(packets)?,
                index.to_str().ok_or("expected index")?.parse()?,
                base.to_str().ok_or("expected time base")?,
            )?;
            println!("source clock and hashes verified channels={channels}");
            return Ok(());
        }
    }
    let [_, source, mux] = args.as_slice() else {
        return Err("expected source.dts mux.mp4".into());
    };
    let (channels, packets) =
        plurx_core::fmp4::dts_core::verify(&std::fs::read(source)?, &std::fs::read(mux)?)?;
    println!("channels={channels} packets={packets}");
    Ok(())
}
