use crate::frontend::{Admin, Login, Timeline};
use dioxus::prelude::*;

#[derive(Clone, Routable, Debug, PartialEq)]
#[rustfmt::skip]
pub enum Route {
    #[route("/")]
    Timeline {},
    #[route("/login")]
    Login {},
    #[route("/admin")]
    Admin {},
}
