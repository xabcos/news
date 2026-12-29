#![forbid(unsafe_code)]

mod ai;
mod articles;
mod auth;
mod bookmarks;
mod catalog;
mod clock;
pub mod config;
mod db;
mod digest;
mod email;
pub mod error;
mod feeds;
mod fetch;
mod gallery;
mod insight;
mod jobs;
mod llm;
mod media;
mod payment;
mod reading;
mod reads;
pub mod runner;
mod site;
pub mod state;
#[cfg(test)]
mod test_support;
mod topics;
mod travel;
pub mod web;
mod x;
