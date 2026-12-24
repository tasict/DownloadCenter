//! Every route of the REST API, with who may call it.
//!
//! A route is listed here before there is anything behind it. Until its part
//! of the daemon puts a handler on it with [`Api::serve`](crate::Api::serve),
//! callers that may use it get `503 not_built_yet`.

use dcd_auth::Scope::*;

use crate::route::level::*;
use crate::route::{Route, Rule};

macro_rules! routes {
    ($($method:ident $path:literal $name:ident: $level:ident $(+ $scope:ident)?;)*) => {
        $(
            #[doc = concat!("`", stringify!($method), " ", $path, "`")]
            pub const $name: Route<$level> =
                Route::new(stringify!($method), $path, routes!(@scope $($scope)?));
        )*
        pub(crate) const ALL: &[Rule] = &[$($name.rule),*];
    };
    (@scope) => { None };
    (@scope $scope:ident) => { Some($scope) };
}

// What a token needs stands behind the +. A page needs no scope.
routes! {
    // Oneself
    GET    "/me"                             ME: Anyone;
    PUT    "/me/prefs"                       SET_PREFS: Page;
    GET    "/me/portrait"                    PORTRAIT: Page;
    POST   "/logout"                         LOGOUT: Page;
    GET    "/users"                          USERS: AdministratorPage;
    GET    "/tokens"                         TOKENS: Page;
    POST   "/tokens"                         CREATE_TOKEN: Page;
    PATCH  "/tokens/{id}"                    EDIT_TOKEN: Page;
    DELETE "/tokens/{id}"                    REVOKE_TOKEN: Page;
    POST   "/tokens/{id}/regenerate"         REGENERATE_TOKEN: Page;
    GET    "/tokens/audit"                   TOKEN_AUDIT: Page;

    // Tasks
    GET    "/stats"                          STATS: Anyone + StatsRead;
    GET    "/tasks"                          TASKS: Anyone + TasksRead;
    POST   "/tasks"                          ADD_TASKS: Anyone + TasksAdd;
    POST   "/tasks/torrent"                  ADD_TORRENTS: Anyone + TasksAdd;
    POST   "/tasks/check"                    CHECK_TASKS: Anyone + TasksAdd;
    POST   "/tasks/probe"                    PROBE: Anyone + TasksAdd;
    POST   "/tasks/extract"                  EXTRACT_LINKS: Anyone + TasksAdd;
    // The scope depends on what is to be done
    POST   "/tasks/bulk"                     BULK: Anyone;
    GET    "/tasks/{id}"                     TASK: Anyone + TasksRead;
    PATCH  "/tasks/{id}"                     EDIT_TASK: Anyone + TasksControl;
    DELETE "/tasks/{id}"                     REMOVE_TASK: Anyone + TasksRemove;
    POST   "/tasks/{id}/undo"                UNDO_REMOVE: Page + TasksRemove;
    POST   "/tasks/{id}/pause"               PAUSE: Anyone + TasksControl;
    POST   "/tasks/{id}/resume"              RESUME: Anyone + TasksControl;
    POST   "/tasks/{id}/retry"               RETRY: Anyone + TasksControl;
    GET    "/tasks/{id}/files"               TASK_FILES: Anyone + TasksRead;
    GET    "/tasks/{id}/peers"               TASK_PEERS: Anyone + TasksRead;
    GET    "/tasks/{id}/folder"              TASK_FOLDER: Anyone + TasksRead;
    GET    "/tasks/{id}/log"                 TASK_LOG: Anyone + TasksRead;
    GET    "/tasks/{id}/torrent"             TASK_TORRENT: Reader + TasksRead;
    GET    "/tasks/{id}/preview-info"        PREVIEW_INFO: Anyone + TasksRead;
    GET    "/tasks/{id}/preview"             PREVIEW: Reader + TasksRead;
    GET    "/tasks/{id}/archive"             ARCHIVE: Reader + TasksRead;
    POST   "/tasks/{id}/trackers"            ADD_TRACKERS: Anyone + TasksControl;
    POST   "/tasks/{id}/find-peers"          FIND_PEERS: Anyone + TasksControl;
    GET    "/history"                        HISTORY: Anyone + TasksRead;
    GET    "/trackers/public"                PUBLIC_TRACKERS: Anyone + TasksRead;
    POST   "/trackers/public/refresh"        REFRESH_TRACKERS: Administrator + SettingsWrite;
    GET    "/widget/queue"                   WIDGET_QUEUE: Page;

    // Folders and accounts elsewhere
    GET    "/folders"                        FOLDERS: Anyone + TasksAdd;
    POST   "/folders"                        MAKE_FOLDER: AdministratorPage;
    GET    "/proxies"                        PROXIES: Anyone + TasksAdd;
    GET    "/accounts"                       ACCOUNTS: Page;
    POST   "/accounts"                       ADD_ACCOUNT: Page;
    PATCH  "/accounts/{id}"                  EDIT_ACCOUNT: Page;
    DELETE "/accounts/{id}"                  REMOVE_ACCOUNT: Page;
    POST   "/accounts/{id}/verify"           VERIFY_ACCOUNT: Page;

    // Settings
    GET    "/settings"                       SETTINGS: Administrator + SettingsRead;
    PUT    "/settings"                       CHANGE_SETTINGS: Administrator + SettingsWrite;
    POST   "/settings/proxy-test"            TEST_PROXY: Administrator + SettingsWrite;
    POST   "/settings/port-test"             TEST_PORT: Administrator + SettingsWrite;
    GET    "/schedule"                       SCHEDULE: Administrator + SettingsRead;
    PUT    "/schedule"                       CHANGE_SCHEDULE: Administrator + SettingsWrite;

    // Events, notifications and chats
    GET    "/events"                         EVENTS: Anyone + EventsRead;
    POST   "/events/ticket"                  EVENT_TICKET: Anyone + EventsRead;
    // Whoever opens it has a ticket
    GET    "/events/stream"                  EVENT_STREAM: Public;
    GET    "/channels"                       CHANNELS: Anyone + NotifyManage;
    POST   "/channels"                       ADD_CHANNEL: Anyone + NotifyManage;
    PATCH  "/channels/{id}"                  EDIT_CHANNEL: Anyone + NotifyManage;
    DELETE "/channels/{id}"                  REMOVE_CHANNEL: Anyone + NotifyManage;
    POST   "/channels/{id}/test"             TEST_CHANNEL: Anyone + NotifyManage;
    GET    "/channels/{id}/deliveries"       CHANNEL_DELIVERIES: Anyone + NotifyManage;
    POST   "/channels/{id}/pair"             PAIR_CHANNEL: Page + NotifyManage;
    GET    "/channels/{id}/links"            CHANNEL_LINKS: Anyone + NotifyManage;
    DELETE "/channels/{id}/links/{chat_user}" REMOVE_LINK: Anyone + NotifyManage;
    GET    "/chat-links"                     CHAT_LINKS: AdministratorPage;
    GET    "/webhooks"                       WEBHOOKS: Anyone + NotifyManage;
    POST   "/webhooks"                       ADD_WEBHOOK: Anyone + NotifyManage;
    PATCH  "/webhooks/{id}"                  EDIT_WEBHOOK: Anyone + NotifyManage;
    DELETE "/webhooks/{id}"                  REMOVE_WEBHOOK: Anyone + NotifyManage;
    POST   "/webhooks/{id}/test"             TEST_WEBHOOK: Anyone + NotifyManage;
    GET    "/webhooks/{id}/deliveries"       WEBHOOK_DELIVERIES: Anyone + NotifyManage;
    GET    "/adapters"                       ADAPTERS: Anyone + NotifyManage;
    POST   "/adapters"                       ADD_ADAPTER: Administrator + SettingsWrite;
    DELETE "/adapters/{id}"                  REMOVE_ADAPTER: Administrator + SettingsWrite;
    // The scope depends on the command
    POST   "/commands"                       COMMANDS: Anyone;
    // LINE signs what it sends
    POST   "/line/{id}"                      LINE: Public;

    // Search
    GET    "/search/sources"                 SEARCH_SOURCES: Anyone + SearchUse;
    POST   "/search"                         START_SEARCH: Anyone + SearchUse;
    GET    "/search/{id}"                    SEARCH: Anyone + SearchUse;
    DELETE "/search/{id}"                    END_SEARCH: Anyone + SearchUse;
    GET    "/search/{id}/torrent/{ref}"      SEARCH_TORRENT: Anyone + SearchUse;
    GET    "/search/plugins"                 PLUGINS: AdministratorPage;
    POST   "/search/plugins"                 ADD_PLUGIN: AdministratorPage;
    POST   "/search/plugins/inspect"         INSPECT_PLUGIN: AdministratorPage;
    POST   "/search/plugins/test"            TRY_PLUGIN: AdministratorPage;
    GET    "/search/plugins/{id}"            PLUGIN: AdministratorPage;
    PUT    "/search/plugins/{id}"            EDIT_PLUGIN: AdministratorPage;
    DELETE "/search/plugins/{id}"            REMOVE_PLUGIN: AdministratorPage;
    POST   "/search/plugins/{id}/test"       TEST_PLUGIN: AdministratorPage;
    POST   "/search/plugins/{id}/verify"     VERIFY_PLUGIN: AdministratorPage;

    // The package itself
    GET    "/import"                         IMPORT_STATE: AdministratorPage;
    POST   "/import"                         IMPORT: AdministratorPage;
    POST   "/import/stop-official"           STOP_OFFICIAL: AdministratorPage;
    GET    "/update"                         UPDATE: AdministratorPage;
    GET    "/update/job"                     UPDATE_JOB: AdministratorPage;
    POST   "/update/check"                   CHECK_UPDATE: AdministratorPage;
    PUT    "/update/settings"                UPDATE_SETTINGS: AdministratorPage;
    POST   "/update/install"                 INSTALL_UPDATE: AdministratorPage;
    GET    "/analytics"                      ANALYTICS: AdministratorPage;
    PUT    "/analytics"                      CHANGE_ANALYTICS: AdministratorPage;
    POST   "/analytics/ui"                   COUNT_CLICKS: Page;
    GET    "/diagnostics/logs"               DIAGNOSTICS: AdministratorPage;
    GET    "/diagnostics/code/{code}"        DIAGNOSTICS_CODE: AdministratorPage;
}
