#[tokio::main(flavor = "current_thread")]
async fn main() {
    if let Err(err) = stage_mcp::bridge::run_stdio_bridge().await {
        // トークン等の秘密は bridge 内部で一切出力しない前提。エラー概要のみ stderr へ出す。
        eprintln!("ai-on-stage-bridge error: {}", err);
        std::process::exit(1);
    }
}
