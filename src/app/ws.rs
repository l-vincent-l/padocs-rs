pub mod documents {
    pub mod id {
        use topcoat::{
            Result,
            context::Cx,
            l10n::locale,
            router::{
                content::websocket::{Message, WebSocketUpgrade},
                error::{forbidden, not_found, unauthorized},
                module_param,
                response::Response,
                route,
            },
        };
        use uuid::Uuid;

        use crate::{
            auth::{current_user, db, hub},
            collab::{ControlMessage, RoomBroadcast},
            domain::{
                documents::get_document_role,
                policy::{Action, can},
            },
        };

        module_param!(pub id);

        #[route(GET)]
        pub async fn ws_doc(cx: &Cx, upgrade: WebSocketUpgrade) -> Result<Response> {
            let doc_id = id(cx).to_string();
            let Some(user) = current_user(cx).await? else {
                return Err(unauthorized().into());
            };
            let role = get_document_role(db(cx), &user.id, &doc_id)?;
            if !can(role, Action::Read) {
                return Err(forbidden().into());
            }

            let db_handle = db(cx).clone();
            let hub_handle = hub(cx).clone();
            let Some(room) = hub_handle.get_or_open(&db_handle, &doc_id) else {
                return Err(not_found().into());
            };
            let client_id = Uuid::new_v4().to_string();
            let loc = locale(cx).id().to_string();

            upgrade.on_upgrade(move |mut socket| async move {
                let mut rx = room.subscribe();
                let presence =
                    room.join(client_id.clone(), user.id.clone(), user.email.clone(), false);

                if let Ok(json) = serde_json::to_string(&presence)
                    && socket.send(Message::Text(json.into())).await.is_err()
                {
                    room.leave(&client_id);
                    return;
                }
                if socket
                    .send(Message::Binary(room.encode_sync_step1().into()))
                    .await
                    .is_err()
                {
                    room.leave(&client_id);
                    return;
                }

                loop {
                    tokio::select! {
                        incoming = socket.recv() => {
                            match incoming {
                                Some(Ok(Message::Binary(bytes))) => {
                                    let replies = room.handle_yjs_binary(
                                        &client_id,
                                        &user.id,
                                        false,
                                        &loc,
                                        &bytes,
                                    );
                                    for reply in replies {
                                        if socket.send(Message::Binary(reply.into())).await.is_err() {
                                            break;
                                        }
                                    }
                                }
                                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                                _ => {}
                            }
                        }
                        bcast = rx.recv() => {
                            match bcast {
                                Ok(RoomBroadcast::YjsUpdate { sender_id, payload }) => {
                                    if sender_id != client_id
                                        && socket.send(Message::Binary(payload.into())).await.is_err()
                                    {
                                        break;
                                    }
                                }
                                Ok(RoomBroadcast::Awareness { sender_id, payload }) => {
                                    if sender_id != client_id
                                        && socket.send(Message::Binary(payload.into())).await.is_err()
                                    {
                                        break;
                                    }
                                }
                                Ok(RoomBroadcast::Control(ControlMessage::AccessChanged { .. })) => {
                                    match hub_handle.verify_access(&doc_id, Some(&user.id), None) {
                                        Some(editable) => {
                                            let msg = ControlMessage::AccessChanged { editable };
                                            if let Ok(json) = serde_json::to_string(&msg)
                                                && socket.send(Message::Text(json.into())).await.is_err()
                                            {
                                                break;
                                            }
                                        }
                                        None => {
                                            if let Ok(json) = serde_json::to_string(&ControlMessage::Revoked) {
                                                let _ = socket.send(Message::Text(json.into())).await;
                                            }
                                            break;
                                        }
                                    }
                                }
                                Ok(RoomBroadcast::Control(ctrl)) => {
                                    let revoked = matches!(ctrl, ControlMessage::Revoked);
                                    if let Ok(json) = serde_json::to_string(&ctrl)
                                        && socket.send(Message::Text(json.into())).await.is_err()
                                    {
                                        break;
                                    }
                                    if revoked {
                                        break;
                                    }
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                            }
                        }
                    }
                }

                let remaining = room.leave(&client_id);
                if remaining == 0 {
                    hub_handle.schedule_cleanup_if_empty(db_handle, doc_id);
                }
            })
        }
    }
}

pub mod public {
    pub mod token {
        use topcoat::{
            Result,
            context::Cx,
            router::{
                content::websocket::{Message, WebSocketUpgrade},
                error::not_found,
                module_param,
                response::Response,
                route,
            },
        };
        use uuid::Uuid;

        use crate::{
            auth::{db, hub},
            collab::{ControlMessage, RoomBroadcast},
            domain::sharing::get_public_document,
        };

        module_param!(pub token);

        #[route(GET)]
        pub async fn ws_public(cx: &Cx, upgrade: WebSocketUpgrade) -> Result<Response> {
            let tok = token(cx).to_string();
            let Some(doc) = get_public_document(db(cx), &tok)? else {
                return Err(not_found().into());
            };
            let doc_id = doc.id.clone();
            let db_handle = db(cx).clone();
            let hub_handle = hub(cx).clone();
            let Some(room) = hub_handle.get_or_open(&db_handle, &doc_id) else {
                return Err(not_found().into());
            };
            let client_id = format!("pub-{}", Uuid::new_v4());

            upgrade.on_upgrade(move |mut socket| async move {
                let mut rx = room.subscribe();
                let _ = room.join(
                    client_id.clone(),
                    "public".to_string(),
                    "Reader".to_string(),
                    true,
                );

                if socket
                    .send(Message::Binary(room.encode_sync_step1().into()))
                    .await
                    .is_err()
                {
                    room.leave(&client_id);
                    return;
                }

                loop {
                    tokio::select! {
                        incoming = socket.recv() => {
                            match incoming {
                                Some(Ok(Message::Binary(bytes))) => {
                                    // Read-only: only SyncStep1 is answered; updates & awareness ignored.
                                    let replies = room.handle_yjs_binary(
                                        &client_id,
                                        "public",
                                        true,
                                        "fr",
                                        &bytes,
                                    );
                                    for reply in replies {
                                        if socket.send(Message::Binary(reply.into())).await.is_err() {
                                            break;
                                        }
                                    }
                                }
                                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                                _ => {}
                            }
                        }
                        bcast = rx.recv() => {
                            match bcast {
                                Ok(RoomBroadcast::YjsUpdate { payload, .. }) => {
                                    if socket.send(Message::Binary(payload.into())).await.is_err() {
                                        break;
                                    }
                                }
                                Ok(RoomBroadcast::Awareness { .. }) => {
                                    // Never expose editors' cursors/identities on public links
                                }
                                Ok(RoomBroadcast::Control(ControlMessage::Presence { .. })) => {}
                                Ok(RoomBroadcast::Control(ControlMessage::AccessChanged { .. })) => {
                                    if hub_handle
                                        .verify_access(&doc_id, None, Some(&tok))
                                        .is_none()
                                    {
                                        if let Ok(json) = serde_json::to_string(&ControlMessage::Revoked) {
                                            let _ = socket.send(Message::Text(json.into())).await;
                                        }
                                        break;
                                    }
                                }
                                Ok(RoomBroadcast::Control(ctrl)) => {
                                    let revoked = matches!(ctrl, ControlMessage::Revoked);
                                    if let Ok(json) = serde_json::to_string(&ctrl)
                                        && socket.send(Message::Text(json.into())).await.is_err()
                                    {
                                        break;
                                    }
                                    if revoked {
                                        break;
                                    }
                                }
                                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                            }
                        }
                    }
                }

                let remaining = room.leave(&client_id);
                if remaining == 0 {
                    hub_handle.schedule_cleanup_if_empty(db_handle, doc_id);
                }
            })
        }
    }
}
