use med_mcp::McpServer;
use serde_json::{Value, json};

#[test]
fn mcp_initialize_edit_and_render_returns_png() {
    let mut server = McpServer::new().expect("mcp server");

    let init = server
        .handle_line(
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }).to_string(),
        )
        .expect("init resp");
    assert_eq!(init["result"]["serverInfo"]["name"], "med-mcp");

    let list = server
        .handle_line(
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }).to_string(),
        )
        .expect("list resp");
    assert!(list["result"]["tools"].as_array().unwrap().len() >= 15);

    let margin = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "margin_roi",
                    "arguments": { "roi_id": 1, "margin_mm": 4.0 }
                }
            })
            .to_string(),
        )
        .expect("margin resp");
    assert_ne!(margin["result"]["isError"], Value::Bool(true));

    let render = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "render_viewport",
                    "arguments": { "view": "quad", "width": 256, "height": 256 }
                }
            })
            .to_string(),
        )
        .expect("render resp");
    let content = render["result"]["content"].as_array().unwrap();
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["mimeType"], "image/png");
    assert!(content[1]["data"].as_str().unwrap().len() > 500);
}
