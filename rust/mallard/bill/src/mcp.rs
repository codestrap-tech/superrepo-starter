use std::{path::PathBuf, sync::Arc};

use anyhow::Result;
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock,
        DiscoverRequestMethod, DiscoverResult, Implementation, ListToolsResult,
        PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    },
    service::RequestContext,
};
use serde_json::Value;
use uuid::Uuid;

use crate::{place::ToolSource, tools};

pub struct Server<P> {
    tools: tools::Tools<P>,
    list: Vec<Tool>,
    requires_session: bool,
}

impl<P: ToolSource> Server<P> {
    pub fn stdio(source: P, existing: Option<Uuid>, journey_file: Option<PathBuf>) -> Self {
        Self::new(
            tools::Tools::new(source, "mallard mcp", existing, journey_file),
            false,
        )
    }

    pub fn http(source: P) -> Self {
        Self::new(tools::Tools::new(source, "mallard mcp", None, None), true)
    }

    fn new(tools: tools::Tools<P>, requires_session: bool) -> Self {
        let list = tools::definitions()
            .into_iter()
            .map(|d| Tool::new(d.name, d.description, Arc::new(d.input_schema)))
            .collect();
        Self {
            tools,
            list,
            requires_session,
        }
    }
}

impl<P: ToolSource> ServerHandler for Server<P> {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("mallard", env!("CARGO_PKG_VERSION")))
            .with_instructions(tools::INSTRUCTIONS)
    }

    async fn discover(&self, _: RequestContext<RoleServer>) -> Result<DiscoverResult, ErrorData> {
        if self.requires_session {
            return Err(ErrorData::method_not_found::<DiscoverRequestMethod>());
        }
        Ok(DiscoverResult::from_server_info(
            self.supported_protocol_versions().into_owned(),
            self.get_info(),
        ))
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(self.list.clone()))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.list.iter().find(|t| t.name == name).cloned()
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let input = Value::Object(request.arguments.unwrap_or_default());
        let output = self.tools.run(&request.name, input).await;
        let mut content = vec![ContentBlock::text(output.text)];
        if output.partial {
            content.push(ContentBlock::text(tools::PARTIAL));
        }
        let mut result = if output.is_error {
            CallToolResult::error(content)
        } else {
            CallToolResult::success(content)
        };
        result.structured_content = output.structured;
        Ok(CallToolResponse::Complete(result))
    }
}
