//! The accounts of a user at file hosters and at sites with a login.

use std::sync::Arc;

use dcd_api::{Answer, Api, Call, Error, Object, routes};
use dcd_auth::Session;
use dcd_hosters::{
    ACCOUNT_KINDS, Account, AccountChange, Hosters, NewAccount, Refused, ServiceInfo, services,
};
use dcd_i18n::{Language, translate};
use dcd_logs::log;
use serde_json::{Value, json};

pub fn serve(api: &mut Api, hosters: &Hosters) {
    let hosters = Arc::new(hosters.clone());
    api.serve(routes::ACCOUNTS, &hosters, list);
    api.serve(routes::ADD_ACCOUNT, &hosters, add);
    api.serve(routes::EDIT_ACCOUNT, &hosters, edit);
    api.serve(routes::REMOVE_ACCOUNT, &hosters, remove);
    api.serve(routes::VERIFY_ACCOUNT, &hosters, verify);
    // The add window shows what links it can take, with and without an account
    api.tell("hosters", |_, language| {
        json!(Vec::from_iter(translated(language)))
    });
}

fn translated(language: Language) -> impl Iterator<Item = ServiceInfo> {
    let say = move |text: &str| translate(language, text).into_owned().into();
    services().into_iter().map(move |service| ServiceInfo {
        title: say(&service.title),
        secret_label: service.secret_label.as_deref().map(say),
        help: service.help.as_deref().map(say),
        ..service
    })
}

fn refused(refused: Refused) -> Error {
    match refused {
        Refused::NotFound => Error::not_found(refused.to_string()),
        Refused::Invalid(why) => Error::failed(why),
        Refused::Store(error) => {
            log!("accounts: the database: {error}");
            Error::internal()
        }
    }
}

/// What the service said is stored in English, by 1.0.x in Chinese.
fn shown(mut account: Account, call: &Call) -> Account {
    if let Some(Value::String(error)) = account.info.get_mut("error") {
        *error = call.say(error).into_owned();
    }
    account
}

fn answer(account: Result<Account, Refused>, call: &Call) -> Result<Answer, Error> {
    let mut object = Object::default();
    object.set("account", &shown(account.map_err(refused)?, call));
    Ok(object.into())
}

async fn list(hosters: &Hosters, by: Session<'_>, call: &mut Call) -> Result<Answer, Error> {
    let accounts = hosters.accounts(by.user()).await.map_err(refused)?;
    let accounts = accounts.into_iter().map(|account| shown(account, call));
    // Nobody can have an account of those that need none
    let services = translated(call.language()).filter(|service| !service.no_account);
    let mut object = Object::default();
    object.set("accounts", &Vec::from_iter(accounts));
    object.set("kinds", &ACCOUNT_KINDS);
    object.set("services", &Vec::from_iter(services));
    Ok(object.into())
}

async fn add(hosters: &Hosters, by: Session<'_>, call: &mut Call) -> Result<Answer, Error> {
    let mut account = NewAccount::default();
    call.json(&mut account).await?;
    answer(hosters.add_account(by.user(), account).await, call)
}

async fn edit(hosters: &Hosters, by: Session<'_>, call: &mut Call) -> Result<Answer, Error> {
    let mut change = AccountChange::default();
    if let Err(error) = call.json(&mut change).await {
        // Whether there is such an account counts more
        let account = hosters.account(by.user(), call.param("id")).await;
        return Err(account.err().map_or(error, refused));
    }
    let id = call.param("id");
    answer(hosters.change_account(by.user(), id, change).await, call)
}

async fn remove(hosters: &Hosters, by: Session<'_>, call: &mut Call) -> Result<Answer, Error> {
    let removed = hosters.delete_account(by.user(), call.param("id")).await;
    removed.map(|()| Answer::ok()).map_err(refused)
}

async fn verify(hosters: &Hosters, by: Session<'_>, call: &mut Call) -> Result<Answer, Error> {
    answer(
        hosters.verify_account(by.user(), call.param("id")).await,
        call,
    )
}
