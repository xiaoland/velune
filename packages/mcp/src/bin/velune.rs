#[cfg(unix)]
#[path = "velune/bridge.rs"]
mod bridge;

#[cfg(unix)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> std::process::ExitCode {
    use std::{path::PathBuf, process::ExitCode};
    use velune_mcp::local_ipc;

    const USAGE: &str = "用法：velune mcp [--socket <绝对路径>] [--check]";
    let mut args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let check = args.last().is_some_and(|arg| arg == "--check");
    if check {
        args.pop();
    }
    let mut args = args.into_iter();
    let socket = match (args.next(), args.next(), args.next(), args.next()) {
        (Some(option), None, None, None) if option == "--help" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        (Some(command), Some(option), None, None) if command == "mcp" && option == "--help" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        (Some(command), None, None, None) if command == "mcp" => local_ipc::default_socket(),
        (Some(command), Some(option), Some(path), None)
            if command == "mcp" && option == "--socket" =>
        {
            PathBuf::from(path)
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::FAILURE;
        }
    };
    let stream = match bridge::connect(&socket).await {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("无法连接 Velune 本机 MCP：{error}");
            return ExitCode::FAILURE;
        }
    };
    if check {
        return match bridge::check(stream).await {
            Ok(report) => {
                println!("{report}");
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("本机 MCP 未完成握手：{error}");
                ExitCode::FAILURE
            }
        };
    }
    if let Err(error) = bridge::run(&socket, stream).await {
        eprintln!("Velune MCP 连接中断：{error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(not(unix))]
fn main() -> std::process::ExitCode {
    eprintln!("此平台暂无 Velune 本机 Unix 套接字入口。");
    std::process::ExitCode::FAILURE
}
