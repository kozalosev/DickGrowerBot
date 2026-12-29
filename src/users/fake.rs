use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use rustc_hash::FxHashMap;
use tonic::{Request, Response, Status};
use tonic::transport::Server;
use tonic::transport::server::TcpIncoming;
use crate::cache::Cache;
use crate::config::{CacheConfig, CacheMode};
use super::generated::{ActivatePremiumRequest, ActivatePremiumResponse, GetUserRequest, GetUsersRequest,
    GetUsersResponse, RegistrationRequest, RegistrationResponse, UpdateUserRequest, User};
use super::generated::update_user_request::Target;
use super::generated::user::Options;
use super::generated::user_service_server::{UserService as UserServiceApi, UserServiceServer};
use super::UserServiceClientGrpc;

/// A user-service on a local port, holding its users by their Telegram ids.
#[derive(Default)]
pub struct FakeUserService {
    users: Mutex<FxHashMap<u64, User>>,
    gets: AtomicUsize,
}

impl FakeUserService {
    /// Starts the service with `users` and connects a client to it, with a cache of its own.
    pub async fn start<const N: usize>(users: [(u64, User); N]) -> (Arc<Self>, UserServiceClientGrpc) {
        let service = Arc::new(Self { users: Mutex::new(users.into_iter().collect()), ..Default::default() });
        let incoming = TcpIncoming::bind("127.0.0.1:0".parse().expect("a valid address"))
            .expect("couldn't bind a port");
        let address = incoming.local_addr().expect("no local address").to_string();
        let server = Server::builder()
            .add_service(UserServiceServer::from_arc(service.clone()))
            .serve_with_incoming(incoming);
        tokio::spawn(server);
        let cache = Cache::connect(CacheConfig::without_redis(CacheMode::Local)).await;
        let client = UserServiceClientGrpc::connect(address, cache, Duration::from_mins(1), Duration::from_secs(5))
            .await.expect("couldn't connect to the fake service");
        (service, client)
    }

    /// How many single users were asked for.
    pub fn gets(&self) -> usize {
        self.gets.load(Ordering::Relaxed)
    }

    pub fn language_of(&self, uid: u64) -> Option<String> {
        self.users.lock().expect("the users are poisoned")
            .get(&uid)?
            .options.as_ref()?
            .language_code.clone()
    }
}

/// A user of the service with the internal `id`, speaking `language_code` if there is one.
pub fn user(id: i64, language_code: Option<&str>) -> User {
    User {
        id,
        name: None,
        options: Some(Options { language_code: language_code.map(ToOwned::to_owned), location: None }),
        is_premium: false,
    }
}

#[tonic::async_trait]
impl UserServiceApi for FakeUserService {
    async fn get(&self, request: Request<GetUserRequest>) -> Result<Response<User>, Status> {
        self.gets.fetch_add(1, Ordering::Relaxed);
        let GetUserRequest { id, by_external_id } = request.into_inner();
        if !by_external_id {
            return Err(Status::invalid_argument("a user is asked for by the Telegram id"))
        }
        let uid = u64::try_from(id)
            .map_err(|_| Status::invalid_argument("not a Telegram id"))?;
        self.users.lock().expect("the users are poisoned")
            .get(&uid)
            .cloned()
            .map(Response::new)
            .ok_or_else(|| Status::not_found("no such user"))
    }

    /// A field mask leaves the user only its options, as the real service does.
    async fn get_many(&self, request: Request<GetUsersRequest>) -> Result<Response<GetUsersResponse>, Status> {
        let GetUsersRequest { ids, by_external_id, fields } = request.into_inner();
        if !by_external_id {
            return Err(Status::invalid_argument("the users are asked for by the Telegram ids"))
        }
        let users = self.users.lock().expect("the users are poisoned");
        let found = ids.into_iter()
            .filter_map(|id| {
                let user = users.get(&u64::try_from(id).ok()?)?;
                let user = match fields {
                    Some(_) => User { options: user.options.clone(), ..Default::default() },
                    None => user.clone(),
                };
                Some((id, user))
            })
            .collect();
        Ok(Response::new(GetUsersResponse { users: found }))
    }

    async fn register(&self, _: Request<RegistrationRequest>) -> Result<Response<RegistrationResponse>, Status> {
        Err(Status::unimplemented("the bot doesn't register users"))
    }

    /// Finds the user by the internal id.
    async fn update(&self, request: Request<UpdateUserRequest>) -> Result<Response<()>, Status> {
        let UpdateUserRequest { id, target } = request.into_inner();
        let mut users = self.users.lock().expect("the users are poisoned");
        let user = users.values_mut()
            .find(|user| user.id == id)
            .ok_or_else(|| Status::not_found("no such user"))?;
        if let Some(Target::Language(code)) = target {
            user.options.get_or_insert_default().language_code = Some(code);
        }
        Ok(Response::new(()))
    }

    async fn activate_premium(
        &self,
        _: Request<ActivatePremiumRequest>,
    ) -> Result<Response<ActivatePremiumResponse>, Status> {
        Err(Status::unimplemented("the bot doesn't sell premium"))
    }
}
