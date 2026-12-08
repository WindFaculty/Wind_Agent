use std::io::Write;
use std::process::ExitCode;

use poc_p5_stream::{ChatClient, ChatEvent, ChatMessage, ChatRequest, cred};
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let Some(command) = args.next() else {
        return usage();
    };

    match command.as_str() {
        "set-key" => {
            let provider = args.next().ok_or("usage: set-key <provider>")?;
            eprint!("API key for {provider} (input hidden): ");
            std::io::stderr().flush()?;
            let key = read_secret_line()?;
            if key.is_empty() {
                return Err("empty key, nothing stored".into());
            }
            cred::write_secret(&provider, &key)?;
            eprintln!(
                "stored {} bytes as {}",
                key.len(),
                cred::target_name(&provider)
            );
        }
        "stream" => {
            let provider = args
                .next()
                .ok_or("usage: stream <provider> <base_url> <model> <prompt>")?;
            let base_url = args
                .next()
                .ok_or("usage: stream <provider> <base_url> <model> <prompt>")?;
            let model = args
                .next()
                .ok_or("usage: stream <provider> <base_url> <model> <prompt>")?;
            let prompt = args
                .next()
                .ok_or("usage: stream <provider> <base_url> <model> <prompt>")?;

            let key = cred::read_secret(&provider)?;
            let client = ChatClient::new(base_url).with_api_key(key);
            let cancel = CancellationToken::new();
            let cancel_on_ctrl_c = cancel.clone();
            tokio::spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                cancel_on_ctrl_c.cancel();
            });

            let request = ChatRequest {
                model,
                messages: vec![ChatMessage::user(prompt)],
            };
            let result = client
                .stream(&request, cancel, |event| match event {
                    ChatEvent::TextDelta(text) => {
                        print!("{text}");
                        let _ = std::io::stdout().flush();
                    }
                    ChatEvent::ToolCallDelta {
                        index, id, name, ..
                    } if id.is_some() || name.is_some() => {
                        eprintln!("\n[tool_call {index} id={id:?} name={name:?}]");
                    }
                    ChatEvent::Usage(usage) => eprintln!(
                        "\n[usage prompt={} completion={} total={}]",
                        usage.prompt_tokens, usage.completion_tokens, usage.total_tokens
                    ),
                    ChatEvent::Finish { reason } => eprintln!("\n[finish {reason}]"),
                    ChatEvent::ToolCallDelta { .. } => {}
                })
                .await;

            match result {
                Ok(()) => println!(),
                Err(poc_p5_stream::ChatError::Cancelled) => eprintln!("\ncancelled"),
                Err(error) => return Err(error.into()),
            }
        }
        _ => return usage(),
    }
    Ok(())
}

fn usage() -> Result<(), Box<dyn std::error::Error>> {
    eprintln!("usage:");
    eprintln!("  poc-p5-stream set-key <provider>");
    eprintln!("  poc-p5-stream stream <provider> <base_url> <model> <prompt>");
    Err("invalid arguments".into())
}

#[cfg(windows)]
fn read_secret_line() -> std::io::Result<String> {
    use std::io::BufRead;

    use windows_sys::Win32::System::Console::{
        ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
    };

    let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    let mut mode = 0u32;
    let is_console = !handle.is_null()
        && handle as isize != -1
        && unsafe { GetConsoleMode(handle, &mut mode) } != 0;

    if is_console {
        unsafe { SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT) };
    }
    let mut line = String::new();
    let read = std::io::stdin().lock().read_line(&mut line);
    if is_console {
        unsafe { SetConsoleMode(handle, mode) };
        eprintln!();
    }
    read?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}
