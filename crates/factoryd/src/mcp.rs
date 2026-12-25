//! `/mcp`의 MCP 서버와 도구 목록. 여기에는 읽기 도구만 둔다.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{tool, tool_handler, tool_router, ErrorData, ServerHandler};

use std::sync::Arc;

use crate::tools::{ontology, status, wiki, ReadState, Slots};

/// 읽기 도구. 저널을 고치는 손잡이를 넣을 필드가 없다.
#[derive(Clone)]
pub struct ReadTools {
    state: Arc<ReadState>,
    slots: Slots,
}

/// 세션을 두지 않는다. 데몬을 다시 켜도 클라이언트가 이어서 부를 수 있다.
pub fn service(state: ReadState) -> StreamableHttpService<ReadTools, NeverSessionManager> {
    let tools = ReadTools {
        state: Arc::new(state),
        slots: Slots::default(),
    };
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .enforce_origin_validation();
    StreamableHttpService::new(move || Ok(tools.clone()), Arc::default(), config)
}

#[tool_router]
impl ReadTools {
    #[tool(
        description = "software-factory의 저널을 ontology 명령줄로 질의한다. 저장된 질의의 목록은 args [\"q\"], 객체 종류와 속성은 args [\"types\"]로 본다.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn ontology_query(
        &self,
        Parameters(input): Parameters<ontology::Input>,
    ) -> Result<CallToolResult, ErrorData> {
        let state = self.state.clone();
        self.slots
            .answer(&self.state.redactor, move || ontology::run(&state, &input))
            .await
    }

    #[tool(
        description = "프로젝트마다 사람을 기다리는 일감(blocked), 검토를 기다리는 일감(waiting), 도는 중인 일감(running)과 factoryd 데몬의 상태를 본다.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn journal_status(
        &self,
        Parameters(input): Parameters<status::Input>,
    ) -> Result<CallToolResult, ErrorData> {
        let state = self.state.clone();
        self.slots
            .answer(&self.state.redactor, move || status::run(&state, &input))
            .await
    }

    #[tool(
        description = "llm-wiki 저장소를 점검한다. 고치지 않고 적을 것만 줄로 낸다. found가 참이면 점검이 찾은 문제나 사람이 볼 것이 있다.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn wiki_check(
        &self,
        Parameters(input): Parameters<wiki::CheckInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let state = self.state.clone();
        self.slots
            .answer(&self.state.redactor, move || wiki::check(&state, &input))
            .await
    }

    #[tool(
        description = "llm-wiki 저장소의 관찰 페이지(wiki/)와 규범(norms/)에서 낱말이 모두 든 페이지를 찾는다. 글자 그대로 찾으므로 조사를 뗀 짧은 낱말이 잘 맞는다.",
        annotations(read_only_hint = true, open_world_hint = false)
    )]
    async fn wiki_search(
        &self,
        Parameters(input): Parameters<wiki::SearchInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let state = self.state.clone();
        self.slots
            .answer(&self.state.redactor, move || wiki::search(&state, &input))
            .await
    }
}

// 버전을 적지 않으면 rmcp의 버전이 나간다. 매크로는 글 상수만 받아 get_info를 직접 적는다
#[tool_handler]
impl ServerHandler for ReadTools {
    fn get_info(&self) -> rmcp::model::ServerConfig {
        use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("factoryd", env!("CARGO_PKG_VERSION")))
    }
}
