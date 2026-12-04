use crate::frontend::{Admin, Login, Timeline};
use dioxus::prelude::*;

#[derive(Clone, Routable, Debug, PartialEq)]
#[rustfmt::skip]
pub enum Route {
    #[route("/timeline")]
    Timeline {},
    #[route("/login")]
    Login {},
    #[route("/admin")]
    Admin {},
    #[route("/:..segments")]
    NotFound { segments: Vec<String> },
}

#[component]
fn NotFound(segments: Vec<String>) -> Element {
    let path = format!("/{}", segments.join("/"));
    rsx! {
        div { class: "page-shell", style: "max-width: 560px; margin: 4rem auto; text-align: center;",
            h2 { "Page not found" }
            p { class: "muted", "No page exists at {path}." }
            p {
                a { href: "/", "Go to Live Itinerary" }
                " · "
                a { href: "/admin", "Go to Admin" }
            }
        }
    }
}
