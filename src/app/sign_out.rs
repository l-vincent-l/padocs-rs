use topcoat::{
    Result,
    context::Cx,
    router::{
        error::{SeeOther, see_other},
        route,
    },
};

use crate::auth::sign_out_user;

#[route(POST)]
pub async fn sign_out(cx: &Cx) -> Result<SeeOther> {
    sign_out_user(cx).await?;
    Ok(see_other("/sign-in"))
}
