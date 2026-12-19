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
    let tools = list["result"]["tools"].as_array().expect("tools array");
    assert!(tools.len() >= 15);
    let tool_names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(tool_names.contains(&"brush_2d"));
    assert!(tool_names.contains(&"oblique_brush"));
    assert!(tool_names.contains(&"nudge_3d"));
    assert!(tool_names.contains(&"deform_3d"));
    assert!(tool_names.contains(&"sculpt_3d"));
    assert!(tool_names.contains(&"finish_stroke"));
    assert!(tool_names.contains(&"set_margin_preview"));
    assert!(!tool_names.iter().any(|n| n.starts_with("vault_")));
    assert!(!tool_names.contains(&"convert_roi_backend"));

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

    let brush = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "brush_2d",
                    "arguments": {
                        "roi_id": 1,
                        "plane": "axial",
                        "slice_index": 30,
                        "center_lps": [2.0, -4.0, -14.0],
                        "radius_mm": 8.0,
                        "erase": false,
                        "slice_lock": true
                    }
                }
            })
            .to_string(),
        )
        .expect("brush resp");
    assert_ne!(brush["result"]["isError"], Value::Bool(true));

    let finish = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "finish_stroke",
                    "arguments": { "roi_id": 1 }
                }
            })
            .to_string(),
        )
        .expect("finish resp");
    assert_ne!(finish["result"]["isError"], Value::Bool(true));

    let preview = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "set_margin_preview",
                    "arguments": { "margin_mm": 3.0 }
                }
            })
            .to_string(),
        )
        .expect("preview resp");
    assert_ne!(preview["result"]["isError"], Value::Bool(true));

    let render = server
        .handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": {
                    "name": "render_viewport",
                    "arguments": { "view": "quad", "width": 256, "height": 256 }
                }
            })
            .to_string(),
        )
        .expect("render resp");
    let content = render["result"]["content"]
        .as_array()
        .expect("content array");
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["mimeType"], "image/png");
    assert!(content[1]["data"].as_str().expect("png base64").len() > 500);
}
