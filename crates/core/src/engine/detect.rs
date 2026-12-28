use super::api::unauthorized;
use super::compatible::Compatible;
use super::llama_server::LlamaServer;
use super::ollama::Ollama;
use super::{Engine, EngineChoice};
use crate::http::{Failure, Reply, Request, Transport};
use crate::options::Options;
use crate::report::ErrorCode;
use crate::text::clean;

/// Recognises the engine and reads the facts that all checks share.
pub(crate) fn detect<'a>(
    transport: &'a dyn Transport,
    options: &'a Options,
) -> Result<Box<dyn Engine + 'a>, Failure> {
    // KoboldCpp imitates the APIs of other engines with fixed values, so it has to be ruled out first.
    let probe = transport.send(&Request::get("/api/extra/version"))?;
    if is_koboldcpp(&probe) {
        return Err(Failure::new(ErrorCode::UnsupportedEngine, "KoboldCpp is not supported"));
    }
    match options.engine {
        EngineChoice::LlamaServer => Ok(Box::new(LlamaServer::connect(transport, options)?)),
        EngineChoice::Ollama => Ok(Box::new(Ollama::connect(transport, options)?)),
        EngineChoice::Auto if is_llama_server(&probe) => {
            Ok(Box::new(LlamaServer::connect(transport, options)?))
        }
        EngineChoice::Auto if probe.status == 401 => Err(unauthorized()),
        EngineChoice::Auto if is_ollama(&transport.send(&Request::get("/"))?) => {
            Ok(Box::new(Ollama::connect(transport, options)?))
        }
        EngineChoice::Auto if describes_llama_server(&transport.send(&Request::get("/props"))?) => {
            Ok(Box::new(LlamaServer::connect(transport, options)?))
        }
        EngineChoice::Auto => {
            Err(Failure::new(ErrorCode::UnknownEngine, "the server is neither llama-server nor Ollama"))
        }
    }
}

/// Like [`detect`], but takes any server as it is. Without its prompts, only its answers can be compared.
pub(crate) fn detect_any<'a>(
    transport: &'a dyn Transport,
    options: &'a Options,
) -> Result<Box<dyn Engine + 'a>, Failure> {
    let is_other = |code| matches!(code, ErrorCode::UnknownEngine | ErrorCode::UnsupportedEngine);
    match detect(transport, options) {
        Err(failure) if options.engine == EngineChoice::Auto && is_other(failure.code) => {
            Ok(Box::new(Compatible { model: options.model.as_deref().map(|model| clean(model, 200)) }))
        }
        found => found,
    }
}

fn is_koboldcpp(reply: &Reply) -> bool {
    reply.is_success()
        && reply
            .json()
            .and_then(|body| Some(body.get("result")?.as_str()?.eq_ignore_ascii_case("koboldcpp")))
            .unwrap_or(false)
}

/// llama-server puts its name in every reply, including errors.
fn is_llama_server(reply: &Reply) -> bool {
    reply.server.as_deref() == Some("llama.cpp")
}

/// Programs in front of a server often leave out its name.
fn describes_llama_server(reply: &Reply) -> bool {
    let Some(props) = reply.json().filter(|_| reply.is_success()) else { return false };
    props.get("default_generation_settings").is_some()
        || props.get("role").is_some_and(|role| role == "router")
}

fn is_ollama(reply: &Reply) -> bool {
    reply.is_success() && reply.body.trim_ascii() == b"Ollama is running"
}
