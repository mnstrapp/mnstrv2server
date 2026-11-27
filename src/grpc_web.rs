//! gRPC-Web support for browsers (the website's `/unregister` page).
//!
//! The tonic server accepts HTTP/1.1 next to HTTP/2, answers CORS preflights and
//! translates `application/grpc-web*` requests into normal gRPC calls. Native
//! HTTP/2 gRPC requests (the mobile app) pass through both layers unchanged.

use std::time::Duration;

use http::{HeaderName, Method, header};
use tonic::transport::Server;
use tonic_web::GrpcWebLayer;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_layer::{Identity, Stack};

const MAX_PREFLIGHT_AGE: Duration = Duration::from_secs(24 * 60 * 60);

pub type GrpcWebServer = Server<Stack<GrpcWebLayer, Stack<CorsLayer, Identity>>>;

/// CORS for browser gRPC-Web calls. Any origin is allowed, matching the Rocket
/// server's `rocket_cors::CorsOptions::default()`; no credentials (cookies) are
/// used, the session token travels in the request message.
pub fn cors_layer() -> CorsLayer {
    CorsLayer::new()
        .allow_origin(AllowOrigin::mirror_request())
        .allow_methods([Method::POST, Method::OPTIONS])
        .allow_headers([
            header::CONTENT_TYPE,
            header::AUTHORIZATION,
            HeaderName::from_static("x-grpc-web"),
            HeaderName::from_static("x-user-agent"),
            HeaderName::from_static("grpc-timeout"),
        ])
        .expose_headers([
            HeaderName::from_static("grpc-status"),
            HeaderName::from_static("grpc-message"),
            HeaderName::from_static("grpc-status-details-bin"),
        ])
        .max_age(MAX_PREFLIGHT_AGE)
}

/// The tonic server builder used by `main`: HTTP/1.1 + CORS + gRPC-Web on top
/// of native gRPC.
pub fn server_builder() -> GrpcWebServer {
    Server::builder()
        .accept_http1(true)
        .layer(cors_layer())
        .layer(GrpcWebLayer::new())
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };
    use tonic::{Code, transport::server::TcpIncoming};

    use super::server_builder;
    use crate::{
        proto::{
            LoginRequest, session_service_client::SessionServiceClient,
            session_service_server::SessionServiceServer,
        },
        services::sessions::SessionServiceImpl,
    };

    /// Starts the layered server on a random local port. Requests used here
    /// fail validation before any database access.
    async fn start_server() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            server_builder()
                .add_service(SessionServiceServer::new(SessionServiceImpl))
                .serve_with_incoming(TcpIncoming::from(listener))
                .await
                .unwrap();
        });
        addr
    }

    async fn http1_exchange(addr: SocketAddr, request: &[u8]) -> String {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(request).await.unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).await.unwrap();
        String::from_utf8_lossy(&response).to_lowercase()
    }

    #[tokio::test]
    async fn answers_cors_preflight() {
        let addr = start_server().await;
        let request = format!(
            "OPTIONS /mnstrv2.SessionService/Login HTTP/1.1\r\n\
             Host: {addr}\r\n\
             Origin: https://mnstrapp.com\r\n\
             Access-Control-Request-Method: POST\r\n\
             Access-Control-Request-Headers: content-type,x-grpc-web,x-user-agent\r\n\
             Connection: close\r\n\r\n"
        );
        let response = http1_exchange(addr, request.as_bytes()).await;
        assert!(response.starts_with("http/1.1 200"), "{response}");
        assert!(
            response.contains("access-control-allow-origin: https://mnstrapp.com"),
            "{response}"
        );
        assert!(response.contains("access-control-allow-methods: post,options"));
        assert!(response.contains("x-grpc-web"));
    }

    #[tokio::test]
    async fn serves_grpc_web_over_http1() {
        let addr = start_server().await;
        // An empty LoginRequest: one uncompressed, zero-length message frame.
        let body = [0u8, 0, 0, 0, 0];
        let head = format!(
            "POST /mnstrv2.SessionService/Login HTTP/1.1\r\n\
             Host: {addr}\r\n\
             Origin: https://mnstrapp.com\r\n\
             Content-Type: application/grpc-web+proto\r\n\
             X-Grpc-Web: 1\r\n\
             Content-Length: {}\r\n\
             Connection: close\r\n\r\n",
            body.len()
        );
        let mut request = head.into_bytes();
        request.extend_from_slice(&body);
        let response = http1_exchange(addr, &request).await;
        assert!(response.starts_with("http/1.1 200"), "{response}");
        assert!(
            response.contains("content-type: application/grpc-web+proto"),
            "{response}"
        );
        assert!(
            response.contains("access-control-allow-origin: https://mnstrapp.com"),
            "{response}"
        );
        assert!(
            response.contains(
                "access-control-expose-headers: grpc-status,grpc-message,grpc-status-details-bin"
            ),
            "{response}"
        );
        // INVALID_ARGUMENT from SessionServiceImpl::login's validation.
        assert!(response.contains("grpc-status: 3"), "{response}");
        assert!(
            response.contains("grpc-message: email%20is%20required"),
            "{response}"
        );
    }

    #[tokio::test]
    async fn native_grpc_still_works() {
        let addr = start_server().await;
        let mut client = SessionServiceClient::connect(format!("http://{addr}"))
            .await
            .unwrap();
        let status = client
            .login(LoginRequest::default())
            .await
            .expect_err("empty login must be rejected");
        assert_eq!(status.code(), Code::InvalidArgument);
        assert_eq!(status.message(), "Email is required");
    }
}
