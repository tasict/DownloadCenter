//! What callers are told, in English. The API translates the sentences by
//! their words, so they stay as they are; `{0}` and `{1}` are filled in.

// A plugin file or the settings of a source. The first argument is the place
// in the file, as in "request.url"
pub(crate) const MISSING: &str = "The field {0} is missing";
pub(crate) const TOO_LONG: &str = "The field {0} is too long";
pub(crate) const NOT_VALID: &str = "The field {0} is not valid";
pub(crate) const UNSUPPORTED: &str = "The field {0} has an unsupported value: {1}";
pub(crate) const CANNOT_HAVE: &str = "A source of type {0} cannot have the field {1}";
pub(crate) const PLUGIN_TOO_LARGE: &str = "The plugin is larger than 64 KiB";
pub(crate) const NOT_JSON: &str = "The plugin is not valid JSON: {0}";
pub(crate) const UNKNOWN_FIELD: &str = "Unknown field {0}";
pub(crate) const UNKNOWN_VARIABLE: &str = "Unknown variable {0}";
pub(crate) const UNKNOWN_SETTING: &str = "Unknown setting {0}";
pub(crate) const BAD_ID: &str =
    "The id must be 2 to 40 lower-case letters, digits or hyphens, starting with a letter or digit";
pub(crate) const BAD_PATH: &str = "The path {0} is not valid";
pub(crate) const BAD_ADDRESS: &str = "The request address is not valid";
pub(crate) const NEEDS_HTTPS: &str = "The request address must use https";
pub(crate) const HOST_FROM_VARIABLE: &str =
    "The host name of the request address must be written out, not taken from a variable";
pub(crate) const HOST_IS_ADDRESS: &str =
    "The request address must name a host, not an IP address or localhost";
pub(crate) const KEYWORD_MISSING: &str = "The request address must contain the search keyword";
pub(crate) const KEYWORD_NOT_USED: &str =
    "The request address of a source matched on the NAS cannot contain the search keyword";
pub(crate) const HEADER_NOT_ALLOWED: &str = "The header {0} is not allowed";
pub(crate) const NO_TITLE: &str = "The field mapping must give a title";
pub(crate) const NO_LINK: &str =
    "The field mapping must give an infohash, a magnet link or a .torrent address";
pub(crate) const BAD_SERVER: &str = "The server address must be an http or https address";
pub(crate) const KEY_IN_ADDRESS: &str =
    "Enter the API key in its own field, not in the server address";

// What an administrator hands in
pub(crate) const NOTHING_GIVEN: &str = "Give the plugin as JSON or as an https address";
pub(crate) const PLUGIN_ADDRESS: &str = "The plugin address must be an https address";
pub(crate) const SERVER_NAME_MISSING: &str = "Enter a name for the Torznab server";
pub(crate) const SERVER_ADDRESS_MISSING: &str = "Enter the address of the Torznab server";

// The settings of a Torznab server and of a plugin of another NAS. Those of a
// plugin file are the file's
pub(crate) const SERVER_ADDRESS: &str = "Server address";
pub(crate) const API_KEY: &str = "API key";
pub(crate) const USER_NAME: &str = "User name";
pub(crate) const PASSWORD: &str = "Password";
