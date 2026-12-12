//! Deterministic protocol peer for receive-order/lifecycle contracts. Plans are
//! deliberately wire frames, independent of the native ownership implementation.
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};
pub struct Scenario {
    next_thread: u64,
    next_turn: u64,
    threads: BTreeMap<String, Value>,
    goals: BTreeMap<String, Value>,
    plans: BTreeMap<String, VecDeque<Value>>,
    config: Value,
    calls: Vec<Value>,
}
impl Default for Scenario {
    fn default() -> Self {
        Self {
            next_thread: 0,
            next_turn: 0,
            threads: BTreeMap::new(),
            goals: BTreeMap::new(),
            plans: BTreeMap::new(),
            config: json!({"shell_environment_policy":{"exclude":["BASE"]}}),
            calls: vec![],
        }
    }
}
impl Scenario {
    pub fn handle(&mut self, message: &Value, output: &Arc<Mutex<std::io::Stdout>>) -> bool {
        let method = message["method"].as_str().unwrap_or("");
        let params = &message["params"];
        let id = message["id"].clone();
        if method == "fixture/configure" {
            if let Some(config) = params.get("config") {
                self.config = config.clone();
            }
            if let Some(method) = params["method"].as_str() {
                self.plans
                    .entry(method.into())
                    .or_default()
                    .push_back(params["plan"].clone());
            }
            super::emit(output, json!({"id":id,"result":{}}));
            return true;
        }
        if method == "fixture/calls" {
            super::emit(output, json!({"id":id,"result":{"calls":self.calls}}));
            return true;
        }
        if !matches!(
            method,
            "config/read"
                | "thread/start"
                | "thread/resume"
                | "thread/fork"
                | "thread/read"
                | "thread/list"
                | "thread/loaded/list"
                | "thread/turns/list"
                | "thread/archive"
                | "thread/unarchive"
                | "permissionProfile/list"
                | "thread/backgroundTerminals/list"
                | "thread/backgroundTerminals/terminate"
                | "thread/backgroundTerminals/clean"
                | "thread/delete"
                | "thread/rollback"
                | "thread/compact/start"
                | "thread/unsubscribe"
                | "turn/start"
                | "turn/steer"
                | "turn/interrupt"
                | "thread/goal/set"
                | "thread/goal/get"
                | "thread/goal/clear"
        ) {
            return false;
        }
        self.calls.push(message.clone());
        let plan = self
            .plans
            .get_mut(method)
            .and_then(VecDeque::pop_front)
            .unwrap_or(Value::Null);
        if method == "thread/fork" {
            super::emit(
                output,
                json!({"method":"fixture/fork/received","params":{"source":params["threadId"]}}),
            );
        }
        let thread = params["threadId"].as_str().unwrap_or("").to_owned();
        let mut events = vec![];
        let default = match method {
            "config/read" => json!({"config":self.config}),
            "thread/start" => {
                self.next_thread += 1;
                let thread_id = format!("native-thread-{}", self.next_thread);
                let data = json!({"id":thread_id,"name":"Native thread","cwd":params["cwd"]});
                self.threads.insert(thread_id, data.clone());
                events.push(json!({"method":"thread/started","params":{"thread":data}}));
                json!({"thread":data})
            }
            "thread/resume" | "thread/read" | "thread/rollback" => {
                let data = self
                    .threads
                    .entry(thread.clone())
                    .or_insert_with(|| json!({"id":thread,"name":"Native thread"}))
                    .clone();
                json!({"thread":data})
            }
            "thread/fork" => {
                self.next_thread += 1;
                let child = plan["child_id"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("native-fork-{}", self.next_thread));
                let data = json!({"id":child,"forkedFromId":thread,"cwd":params["cwd"],"createdAt":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()});
                self.threads.insert(child, data.clone());
                events.push(json!({"method":"thread/started","params":{"thread":data}}));
                json!({"thread":data})
            }
            "thread/delete" => {
                if plan.get("error").is_none() {
                    self.threads.remove(&thread);
                }
                json!({})
            }
            "thread/list" | "thread/loaded/list" | "thread/backgroundTerminals/list" => {
                json!({"data":[],"nextCursor":null})
            }
            "thread/unsubscribe" => json!({"status":"unsubscribed"}),
            "turn/start" => {
                self.next_turn += 1;
                let turn = plan["turn"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("native-turn-{}", self.next_turn));
                events.push(json!({"method":"turn/started","params":{"threadId":thread,"turn":{"id":turn}}}));
                json!({"turn":{"id":turn}})
            }
            "turn/steer" => json!({"turnId":params["expectedTurnId"]}),
            "thread/goal/set" => {
                let goal=self.goals.entry(thread.clone()).or_insert_with(||json!({"threadId":thread,"objective":"Native objective","status":"paused","tokenBudget":null,"createdAt":1,"updatedAt":2,"tokensUsed":0,"timeUsedSeconds":0,"unknown":{"retained":true}}));
                for key in ["objective", "status", "tokenBudget"] {
                    if let Some(value) = params.get(key) {
                        goal[key] = value.clone();
                    }
                }
                json!({"goal":goal})
            }
            "thread/goal/get" => json!({"goal":self.goals.get(&thread)}),
            "thread/goal/clear" => json!({"cleared":self.goals.remove(&thread).is_some()}),
            _ => json!({}),
        };
        if let Some(replacement) = plan["events"].as_array() {
            events = replacement.clone();
        }
        if let Some(delay) = plan["event_delay_ms"].as_u64().filter(|ms| *ms > 0) {
            let output = output.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(delay));
                for event in events {
                    super::emit(&output, event);
                }
            });
        } else {
            for event in events {
                super::emit(output, event);
            }
        }
        if plan["no_response"] == true {
            return true;
        }
        let response = if let Some(error) = plan.get("error") {
            json!({"id":id,"error":error})
        } else {
            json!({"id":id,"result":plan.get("result").unwrap_or(&default)})
        };
        let after = plan["after"].as_array().cloned().unwrap_or_default();
        if let Some(delay) = plan["delay_ms"].as_u64().filter(|ms| *ms > 0) {
            let output = output.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(delay));
                super::emit(&output, response);
                for event in after {
                    super::emit(&output, event);
                }
            });
        } else {
            super::emit(output, response);
            for event in after {
                super::emit(output, event);
            }
        }
        true
    }
}
