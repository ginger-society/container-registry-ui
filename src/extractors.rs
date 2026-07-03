// src/extractors.rs
use okapi::openapi3::Object;
use okapi::openapi3::SecurityRequirement;
use okapi::openapi3::SecurityScheme;
use okapi::openapi3::SecuritySchemeData;
use rocket::http::Status;
use rocket::request::{FromRequest, Outcome, Request};
use rocket_okapi::gen::OpenApiGenerator;
use rocket_okapi::request::OpenApiFromRequest;
use rocket_okapi::request::RequestHeaderInput;

/// The raw bearer/cookie token, forwarded as the registry auth password.
/// Mirrors extractToken() in the old docker-registry.js — falls back to
/// an empty string rather than failing the request, since the registry
/// call itself will reject an empty/invalid token downstream.
pub struct RegistryToken(pub String);

#[rocket::async_trait]
impl<'r> FromRequest<'r> for RegistryToken {
    type Error = ();

    async fn from_request(request: &'r Request<'_>) -> Outcome<Self, Self::Error> {
        if let Some(auth) = request.headers().get_one("Authorization") {
            let token = auth.trim_start_matches("Bearer ").trim();
            if !token.is_empty() {
                return Outcome::Success(RegistryToken(token.to_string()));
            }
        }
        if let Some(cookie) = request.cookies().get("access_token") {
            return Outcome::Success(RegistryToken(cookie.value().to_string()));
        }
        Outcome::Success(RegistryToken(String::new()))
    }
}

impl<'a> OpenApiFromRequest<'a> for RegistryToken {
    fn from_request_input(
        _gen: &mut OpenApiGenerator,
        _name: String,
        _required: bool,
    ) -> rocket_okapi::Result<RequestHeaderInput> {
        let security_scheme = SecurityScheme {
            description: Some("Requires a Bearer token to access".to_owned()),
            data: SecuritySchemeData::ApiKey {
                name: "Authorization".to_owned(),
                location: "header".to_owned(),
            },
            extensions: Object::default(),
        };

        let mut security_req = SecurityRequirement::new();
        security_req.insert("BearerAuth".to_owned(), Vec::new());

        Ok(RequestHeaderInput::Security(
            "BearerAuth".to_owned(),
            security_scheme,
            security_req,
        ))
    }

    fn get_responses(
        _gen: &mut rocket_okapi::gen::OpenApiGenerator,
    ) -> rocket_okapi::Result<okapi::openapi3::Responses> {
        Ok(okapi::openapi3::Responses::default())
    }
}