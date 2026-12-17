//! Run on small lab clips with dts-core-proof source.dts mux.mp4.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().collect();
    let [_, source, mux] = args.as_slice() else {
        return Err("expected source.dts mux.mp4".into());
    };
    let (channels, packets) =
        plurx_core::fmp4::dts_core::verify(&std::fs::read(source)?, &std::fs::read(mux)?)?;
    println!("channels={channels} packets={packets}");
    Ok(())
}
