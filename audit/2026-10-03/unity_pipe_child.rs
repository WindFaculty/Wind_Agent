use std::io::{self, Write};
fn main() {
    let mode = std::env::args().last().unwrap_or_default();
    if mode == "small" {
        println!("WIND_RESULT={{\"ok\":true}}");
        eprintln!("small stderr");
    } else {
        let err = std::thread::spawn(|| {
            io::stderr().write_all(&vec![b'e'; 262_144]).unwrap();
            io::stderr().flush().unwrap();
        });
        io::stdout().write_all(&vec![b'o'; 262_144]).unwrap();
        io::stdout().flush().unwrap();
        err.join().unwrap();
    }
}
