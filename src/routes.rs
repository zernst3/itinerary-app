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
}
