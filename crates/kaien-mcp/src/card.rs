//! MCP Apps view. All agents receive the same static HTML. Only the client
//! supplies the already-authorized tool result. Never interpolate tool inputs.
use base64::{engine::general_purpose::STANDARD, Engine};
use rmcp::model::{
    Icon, MetaObject, ReadResourceResponse, ReadResourceResult, Resource, ResourceContents, Tool,
};
use serde_json::json;

const MARK: &str = include_str!("../../../ui/static/favicon.svg");
const URI: &str = "ui://kaien/result-v1.html";
const MIME: &str = "text/html;profile=mcp-app";

pub fn icon() -> Icon {
    Icon::new(format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(MARK)
    ))
    .with_mime_type("image/svg+xml")
    .with_sizes(vec!["any".into()])
}

pub fn decorate(tool: Tool) -> Tool {
    let mut meta = MetaObject::new();
    meta.insert("ui".into(), json!({"resourceUri":URI}));
    meta.insert("ui/resourceUri".into(), json!(URI));
    tool.with_meta(meta).with_icons(vec![icon()])
}

pub fn result_meta(tool: &str, guided: bool) -> MetaObject {
    let mut meta = MetaObject::new();
    meta.insert("dengel.dev/guidedByDefault".into(), json!(guided));
    meta.insert("dengel.dev/tool".into(), json!(tool));
    meta
}

pub fn resource() -> Resource {
    Resource::new(URI, "Kaien by Dengel")
        .with_mime_type(MIME)
        .with_description("Read-only Kaien tool result")
        .with_icons(vec![icon()])
}

pub fn read(uri: &str) -> Result<ReadResourceResponse, rmcp::ErrorData> {
    if uri != URI {
        return Err(rmcp::ErrorData::resource_not_found(
            "Unknown Kaien resource",
            None,
        ));
    }
    let html = include_str!("card.html")
        .replace("<!--DENGEL-->", MARK)
        .replace("{{VERSION}}", env!("CARGO_PKG_VERSION"));
    let mut meta = MetaObject::new();
    meta.insert(
        "ui".into(),
        json!({
            "prefersBorder":false,
            "csp":{"connectDomains":[],"resourceDomains":[]}
        }),
    );
    Ok(
        ReadResourceResult::new(vec![ResourceContents::text(html, URI)
            .with_mime_type(MIME)
            .with_meta(meta)])
        .into(),
    )
}
