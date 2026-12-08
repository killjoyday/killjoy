//! The account's face to JavaScript. Each method takes and returns JSON
//! text in the local API's shapes; a failure is thrown as an `Error` whose
//! message starts with `bad_request: ` when the request was malformed.

use wasm_bindgen::prelude::*;

use crate::{Core, Fail};

fn thrown(fail: Fail) -> JsError {
    JsError::new(&fail.0)
}

#[wasm_bindgen]
pub struct Account(Core);

#[wasm_bindgen]
impl Account {
    #[wasm_bindgen(constructor)]
    pub fn new(setup: &str) -> Result<Account, JsError> {
        Core::new(setup).map(Account).map_err(thrown)
    }

    pub fn cursor(&self) -> f64 {
        self.0.cursor()
    }

    pub fn len(&self) -> u32 {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn set_zone(&mut self, zone: &str) {
        self.0.set_zone(zone);
    }

    pub fn set_grants(&mut self, listed: &str, now: f64) -> Result<bool, JsError> {
        self.0.set_grants(listed, now).map_err(thrown)
    }

    pub fn first_v2(&self) -> Option<f64> {
        self.0.first_v2()
    }

    pub fn disputes(&self) -> Result<String, JsError> {
        self.0.disputes().map_err(thrown)
    }

    pub fn ingest(&mut self, events: &str) -> Result<String, JsError> {
        self.0.ingest(events).map_err(thrown)
    }

    pub fn rules(&mut self, at: &str) -> Result<String, JsError> {
        self.0.rules(at).map_err(thrown)
    }

    pub fn explain_rule(&self, rule: &str, at: &str) -> Result<String, JsError> {
        self.0.explain_rule(rule, at).map_err(thrown)
    }

    pub fn usage_summary(&self, query: &str, now: f64) -> Result<String, JsError> {
        self.0.usage_summary(query, now).map_err(thrown)
    }

    pub fn usage_detail(&self, query: &str) -> Result<String, JsError> {
        self.0.usage_detail(query).map_err(thrown)
    }

    pub fn events(&self, query: &str) -> Result<String, JsError> {
        self.0.events(query).map_err(thrown)
    }

    pub fn proposals(&self, now: f64) -> Result<String, JsError> {
        self.0.proposals(now).map_err(thrown)
    }

    pub fn unlock_requests(&self, query: &str, now: f64) -> Result<String, JsError> {
        self.0.unlock_requests(query, now).map_err(thrown)
    }

    pub fn places(&self, now: f64) -> Result<String, JsError> {
        self.0.places(now).map_err(thrown)
    }

    pub fn context(&self, now: f64) -> Result<String, JsError> {
        self.0.context(now).map_err(thrown)
    }

    pub fn devices(&self, now: f64) -> Result<String, JsError> {
        self.0.devices(now).map_err(thrown)
    }

    pub fn decide(&self, query: &str, at: &str) -> Result<String, JsError> {
        self.0.decide(query, at).map_err(thrown)
    }

    pub fn new_rule(&self, rule: &str) -> Result<String, JsError> {
        self.0.new_rule(rule).map_err(thrown)
    }

    pub fn template_rule(&self, template: &str, now: f64) -> Result<String, JsError> {
        self.0.template_rule(template, now).map_err(thrown)
    }

    pub fn rules_missing(&self) -> Result<String, JsError> {
        self.0.rules_missing().map_err(thrown)
    }

    pub fn releases(&self, at: &str) -> Result<String, JsError> {
        self.0.releases(at).map_err(thrown)
    }
}

#[wasm_bindgen]
pub fn lookup_catalog(query: &str) -> Result<String, JsError> {
    crate::lookup_catalog(query).map_err(thrown)
}
