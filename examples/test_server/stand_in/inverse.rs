//! A route under `/api/nets/{net}` read back as the protocol request it
//! stands for: the inverse of the viewer's `relay::route`, which turns a
//! request line into a route. The routes are the server's version 2
//! build's, where no name is a segment of a route.
//!
//! The reads take their parameters from the query: numbers as numbers, the
//! place, the nested id and a port as text, and `path` as the JSON text of
//! its list of steps. `GET /place-tokens` needs its `place`. `query`,
//! `set_filter`, `inject`, `press`, `switch_on` (`POST /enable`),
//! `switch_off` (`POST /disable`), `POST /distinct`, `fire` and `step` take
//! theirs from the JSON body, which `fire` and `step` may leave out; `GET
//! /distinct`, which the server keeps for plain place names, from the
//! query. `start`, `stop` and `reset` take none.
//! `client` is the server's, never the runner's, and is left out. A field
//! given as `null` is absent, as the relay leaves it out.

use serde_json::{Map, Value, json};

use super::wire::decode;

/// One protocol request: its method and its params.
#[derive(Debug, Clone, PartialEq)]
pub struct Routed {
    pub method: String,
    pub params: Value,
}

/// Why a route is not a request: the status, the protocol's code when it
/// has one (the body's `reason`), and the words (its `detail`).
#[derive(Debug, Clone, PartialEq)]
pub struct Refused {
    pub status: u16,
    pub reason: Option<&'static str>,
    pub detail: String,
}

impl Refused {
    /// The body of the answer, `{detail, reason}` as the server writes a
    /// refusal, or `{detail}` alone for a route that does not exist, as
    /// FastAPI writes one.
    pub fn body(&self) -> Value {
        match self.reason {
            Some(reason) => json!({"detail": self.detail, "reason": reason}),
            None => json!({"detail": self.detail}),
        }
    }
}

/// `422 invalid_params`, as the server refuses a parameter it cannot read.
fn invalid(detail: String) -> Refused {
    Refused {
        status: 422,
        reason: Some("invalid_params"),
        detail,
    }
}

/// The request `method` on `rest`, the part of the path after
/// `/api/nets/{net}` (its segments still percent-encoded), with `query`
/// decoded and the body as text, stands for.
pub fn request(
    method: &str,
    rest: &str,
    query: &[(String, String)],
    body: &str,
) -> Result<Routed, Refused> {
    let segments: Vec<String> = rest
        .trim_start_matches('/')
        .split('/')
        .map(decode)
        .collect();
    let segments: Vec<&str> = segments.iter().map(String::as_str).collect();
    let routed = |method: &str, params: Map<String, Value>| Routed {
        method: method.to_string(),
        params: Value::Object(params),
    };
    match (method, segments.as_slice()) {
        ("GET", ["execution", "state"]) => {
            let mut params = numbers(query, &["token_limit"])?;
            params.extend(address(query)?);
            Ok(routed("get_state", params))
        }
        ("GET", ["execution", "history"]) => {
            let mut params = numbers(query, &["after", "limit"])?;
            params.extend(address(query)?);
            Ok(routed("get_log", params))
        }
        ("GET", ["tokens", id]) => {
            let mut params = Map::new();
            params.insert("id".into(), json!(id));
            params.extend(address(query)?);
            Ok(routed("get_token", params))
        }
        ("GET", ["place-tokens"]) => {
            let mut params = Map::new();
            let place = first(query, "place").ok_or_else(|| {
                invalid("`place` is required: the place whose tokens to read".into())
            })?;
            params.insert("place".into(), json!(place));
            if let Some(port) = first(query, "port") {
                params.insert("port".into(), json!(port));
            }
            params.extend(numbers(query, &["offset", "limit"])?);
            params.extend(address(query)?);
            Ok(routed("get_place_tokens", params))
        }
        ("POST", ["distinct"]) => Ok(routed(
            "distinct",
            fields(body, &["key", "places", "path", "nested_id"])?,
        )),
        ("GET", ["distinct"]) => {
            let mut params = Map::new();
            if let Some(key) = first(query, "key") {
                params.insert("key".into(), json!(key));
            }
            let places: Vec<&str> = query
                .iter()
                .filter(|(key, _)| key == "places")
                .map(|(_, place)| place.as_str())
                .collect();
            if !places.is_empty() {
                params.insert("places".into(), json!(places));
            }
            params.extend(address(query)?);
            Ok(routed("distinct", params))
        }
        ("POST", ["query"]) => Ok(routed(
            "query",
            fields(
                body,
                &[
                    "filter",
                    "places",
                    "prefix",
                    "token_limit",
                    "path",
                    "nested_id",
                ],
            )?,
        )),
        ("POST", ["filter"]) => Ok(routed(
            "set_filter",
            fields(body, &["filter", "places", "prefix", "path", "nested_id"])?,
        )),
        ("POST", ["execution", "fire"]) => {
            Ok(routed("fire", fields(body, &["transition", "wait"])?))
        }
        ("POST", ["execution", "step"]) => Ok(routed("step", fields(body, &["wait"])?)),
        ("POST", ["execution", control @ ("start" | "stop" | "reset")]) => {
            Ok(routed(control, Map::new()))
        }
        ("POST", ["inject"]) => {
            let mut params = fields(body, &["place", "port", "path", "nested_id"])?;
            // A token may be JSON's null, which is a token all the same.
            if let Some(token) = object(body)?.remove("token") {
                params.insert("token".into(), token);
            }
            Ok(routed("inject", params))
        }
        ("POST", ["enable"]) => Ok(routed("switch_on", fields(body, &["transition"])?)),
        ("POST", ["disable"]) => Ok(routed("switch_off", fields(body, &["transition"])?)),
        ("POST", ["press"]) => Ok(routed("press", fields(body, &["control", "value"])?)),
        (
            _,
            [
                "execution",
                "state" | "history" | "fire" | "step" | "start" | "stop" | "reset",
            ]
            | ["tokens", _]
            | [
                "place-tokens" | "distinct" | "query" | "filter" | "inject" | "press" | "enable"
                | "disable",
            ],
        ) => Err(Refused {
            status: 405,
            reason: None,
            detail: "Method Not Allowed".into(),
        }),
        _ => Err(Refused {
            status: 404,
            reason: None,
            detail: "Not Found".into(),
        }),
    }
}

/// The first value of a query parameter.
fn first<'a>(query: &'a [(String, String)], name: &str) -> Option<&'a str> {
    query
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// The query parameters among `names` that are present, as numbers.
fn numbers(query: &[(String, String)], names: &[&str]) -> Result<Map<String, Value>, Refused> {
    let mut params = Map::new();
    for &name in names {
        if let Some(text) = first(query, name) {
            let number: u64 = text
                .parse()
                .map_err(|_| invalid(format!("`{name}` must be a whole number, not {text:?}")))?;
            params.insert(name.into(), json!(number));
        }
    }
    Ok(params)
}

/// An inner net's address from the query: the nested id as it is, and the
/// path read from the JSON text of its list.
fn address(query: &[(String, String)]) -> Result<Map<String, Value>, Refused> {
    let mut params = Map::new();
    if let Some(text) = first(query, "path") {
        let path: Value = serde_json::from_str(text)
            .map_err(|error| invalid(format!("`path` is not the JSON text of a list: {error}")))?;
        params.insert("path".into(), path);
    }
    if let Some(nested_id) = first(query, "nested_id") {
        params.insert("nested_id".into(), json!(nested_id));
    }
    Ok(params)
}

/// The body as a JSON object; an empty body is an empty object.
fn object(body: &str) -> Result<Map<String, Value>, Refused> {
    if body.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str(body) {
        Ok(Value::Object(fields)) => Ok(fields),
        Ok(_) => Err(invalid("the body must be a JSON object".into())),
        Err(error) => Err(invalid(format!("the body is not JSON: {error}"))),
    }
}

/// The fields of the body among `names` that are present and not `null`.
fn fields(body: &str, names: &[&str]) -> Result<Map<String, Value>, Refused> {
    let mut all = object(body)?;
    Ok(names
        .iter()
        .filter_map(|&name| {
            all.remove(name)
                .filter(|value| !value.is_null())
                .map(|value| (name.to_string(), value))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn a_route_the_relay_does_not_write_is_not_found_or_not_allowed() {
        let refused = request("GET", "/nowhere", &[], "").expect_err("no route");
        assert_eq!((refused.status, refused.reason), (404, None));
        assert_eq!(refused.body(), json!({"detail": "Not Found"}));
        let refused = request("GET", "/execution/step", &[], "").expect_err("a POST");
        assert_eq!(refused.status, 405);
        let refused = request("POST", "/execution/state", &[], "").expect_err("a GET");
        assert_eq!(refused.status, 405);
    }

    #[test]
    fn what_cannot_be_read_is_invalid_params() {
        for (pairs, body) in [
            (vec![("token_limit", "ten")], ""),
            (vec![("path", "transit/Depot")], ""),
        ] {
            let refused =
                request("GET", "/execution/state", &query(&pairs), body).expect_err("unreadable");
            assert_eq!(
                (refused.status, refused.reason),
                (422, Some("invalid_params"))
            );
        }
        let refused = request("POST", "/inject", &[], "[1, 2]").expect_err("not an object");
        assert_eq!(refused.reason, Some("invalid_params"));
        let refused = request("POST", "/press", &[], "{").expect_err("not JSON");
        assert_eq!(refused.reason, Some("invalid_params"));
    }

    #[test]
    fn a_name_is_a_query_value_or_a_field_and_the_client_is_left_out() {
        let routed = request(
            "GET",
            "/place-tokens",
            &query(&[
                ("place", "Staging Area/7"),
                ("offset", "0"),
                ("client", "c-1"),
                ("port", "In"),
            ]),
            "",
        )
        .expect("a route");
        assert_eq!(routed.method, "get_place_tokens");
        assert_eq!(
            routed.params,
            json!({"place": "Staging Area/7", "offset": 0, "port": "In"})
        );
        let refused =
            request("GET", "/place-tokens", &query(&[("offset", "0")]), "").expect_err("no place");
        assert_eq!(refused.reason, Some("invalid_params"));
        let routed = request(
            "POST",
            "/disable",
            &[],
            r#"{"transition": "Dispatch Truck"}"#,
        )
        .expect("a route");
        assert_eq!(
            (routed.method.as_str(), routed.params),
            ("switch_off", json!({"transition": "Dispatch Truck"}))
        );
        // `distinct` by POST, a port among the places as its pair, and by
        // GET with plain names, as the server keeps it.
        let places = json!(["Forest", {"place": "Level 1", "port": "Lobby"}]);
        let body = json!({"key": "class", "places": places, "nested_id": "c-17"});
        let routed = request("POST", "/distinct", &[], &body.to_string()).expect("a route");
        assert_eq!(
            (routed.method.as_str(), &routed.params),
            ("distinct", &body)
        );
        let routed = request(
            "GET",
            "/distinct",
            &query(&[
                ("key", "class"),
                ("places", "Forest"),
                ("places", "Wet Land"),
            ]),
            "",
        )
        .expect("a route");
        assert_eq!(
            routed.params,
            json!({"key": "class", "places": ["Forest", "Wet Land"]})
        );
        // The version 1 routes are gone.
        for (method, path) in [
            ("GET", "/places/Staging%20Area/tokens"),
            ("POST", "/transitions/Sort/enable"),
        ] {
            let refused = request(method, path, &[], "").expect_err("gone");
            assert_eq!(refused.status, 404, "{method} {path}");
        }
        // A null token is a token; a null port is none.
        let routed = request(
            "POST",
            "/inject",
            &[],
            r#"{"place": "A", "token": null, "port": null}"#,
        )
        .expect("a route");
        assert_eq!(routed.params, json!({"place": "A", "token": null}));
    }
}
