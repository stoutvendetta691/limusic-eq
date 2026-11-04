//! Parse a preset file and print what the importer makes of it:
//! `cargo run -p player --example peq_check -- preset.txt`
fn main() {
    let path = std::env::args().nth(1).expect("usage: peq_check <preset.txt>");
    let bytes = std::fs::read(&path).expect("read");
    match player::peq::apo::parse(&bytes) {
        Ok(curve) => {
            println!("{curve:#?}");
            println!("{:?}", player::peq::dsp::headroom(&curve));
            println!("{}", player::peq::dsp::filter_chain(&curve).unwrap_or_default());
        }
        Err(issues) => issues.iter().for_each(|e| eprintln!("{e}")),
    }
}
