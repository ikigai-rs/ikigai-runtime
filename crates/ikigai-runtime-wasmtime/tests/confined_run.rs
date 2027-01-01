//! How a run is confined when a granted name uses other names (`docs/design/agent-guest.md`,
//! section 5.1; ledger #5629). Only ikigai-core is exercised: no guest and no engine.

use std::sync::Arc;

use ikigai_core::{
    AsyncFnEndpoint, Capability, Confine, Endpoint, EndpointSpace, Error, Exact, FnEndpoint, Iri,
    Kernel, Level, Mount, ReprType, Representation, Request, Space, Verb,
};

const ASK: &str = "urn:llm:ask";
const PROVIDER: &str = "urn:llm:local:ask";

fn iri(name: &str) -> Iri {
    Iri::parse(name).unwrap()
}

/// An endpoint that answers what `name` answers.
fn reads(name: &'static str) -> Arc<dyn Endpoint> {
    Arc::new(AsyncFnEndpoint::new("reads", move |inv| {
        Box::pin(async move { inv.source(&iri(name)).await })
    }))
}

fn provider() -> FnEndpoint {
    FnEndpoint::new("provider", |_| {
        Ok(Representation::new(
            ReprType::new("text/plain"),
            b"an answer".to_vec(),
        ))
    })
}

/// Run a program that reads `asks`, confined to `names`.
async fn run(names: Arc<dyn Space>, asks: &'static str) -> Result<Vec<u8>, Error> {
    let confined = Confine::new(iri("urn:run:id:1"), names, reads(asks));
    let root = EndpointSpace::new().bind_arc(Exact::new("urn:program"), Arc::new(confined));
    Kernel::new(Arc::new(root))
        .issue(
            Request::new(Verb::Source, iri("urn:program")),
            &Capability::root(),
        )
        .await
        .map(|answer| answer.bytes.to_vec())
}

fn unresolved(answer: Result<Vec<u8>, Error>) -> bool {
    matches!(answer, Err(Error::Unresolved(ref name)) if name.as_str() == PROVIDER)
}

#[tokio::test]
async fn a_confined_run_reaches_what_a_granted_name_uses_and_cannot_name_it() {
    // Only the granted name: its own sub-request has nowhere to go.
    let only = || Arc::new(EndpointSpace::new().bind_arc(Exact::new(ASK), reads(PROVIDER)));
    assert!(unresolved(run(only(), ASK).await));

    // Both names: it works, and the program can call the provider itself.
    let both = || {
        Arc::new(
            EndpointSpace::new()
                .bind_arc(Exact::new(ASK), reads(PROVIDER))
                .bind(Exact::new(PROVIDER), provider()),
        )
    };
    assert_eq!(run(both(), ASK).await.unwrap(), b"an answer");
    assert_eq!(run(both(), PROVIDER).await.unwrap(), b"an answer");

    // The module as a level, behind a mount on the granted name: it works, and the program
    // cannot name the provider.
    let level = || {
        let module = Level::new(iri("urn:run-level:llm"), both());
        Arc::new(Mount::new(ASK, Arc::new(module)))
    };
    assert_eq!(run(level(), ASK).await.unwrap(), b"an answer");
    assert!(unresolved(run(level(), PROVIDER).await));
}
