use std::process::exit;

fn usage() -> ! {
    eprintln!("usage: filetool --input <path> --output <path> [--upper] [--dry-run]");
    exit(2)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut input: Option<String> = None;
    let mut output: Option<String> = None;
    let mut upper = false;
    let mut dry_run = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--input" => {
                index += 1;
                input = args.get(index).cloned();
            }
            "--output" => {
                index += 1;
                output = args.get(index).cloned();
            }
            "--upper" => upper = true,
            "--dry-run" => dry_run = true,
            _ => usage(),
        }
        index += 1;
    }
    let (Some(input), Some(output)) = (input, output) else {
        usage();
    };
    let content = match std::fs::read_to_string(&input) {
        Ok(content) => content,
        Err(error) => {
            eprintln!("cannot read {input}: {error}");
            exit(2);
        }
    };
    let content = if upper { content.to_uppercase() } else { content };
    if dry_run {
        println!("WOULD WRITE {output}: {content}");
        return;
    }
    if let Err(error) = std::fs::write(&output, &content) {
        eprintln!("cannot write {output}: {error}");
        exit(2);
    }
    println!("WROTE {output}: {} bytes", content.len());
}
