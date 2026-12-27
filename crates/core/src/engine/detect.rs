use super::api::unauthorized;
use super::llama_server::LlamaServer;
use super::ollama::Ollama;
use super::{Engine, EngineChoice};
use crate::http::{Failure, Reply, Request, Transport};
use crate::options::Options;
use crate::report::ErrorCode;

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
        EngineChoice::Auto => {
            Err(Failure::new(ErrorCode::UnknownEngine, "the server is neither llama-server nor Ollama"))
        }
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

fn is_ollama(reply: &Reply) -> bool {
    reply.is_success() && reply.body.trim_ascii() == b"Ollama is running"
}
