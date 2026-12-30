pub mod documents {
    pub mod id {
        use topcoat::{
            Result,
            context::Cx,
            l10n::locale,
            router::{
                content::websocket::{Message, WebSocketUpgrade},
                error::{forbidden, not_found, unauthorized},
                module_param, query_params,
                response::Response,
                route,
            },
        };
        use uuid::Uuid;

        use crate::{
            auth::{current_user, db, hub},
            collab::{ClientMessage, ServerMessage},
            domain::{
                documents::get_document_role,
                policy::{Action, can},
            },
        };

        module_param!(pub id);

        #[query_params]
        struct WsQuery {
            client_id: Option<String>,
        }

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
            let client_id = query_params::<WsQuery>(cx)
                .ok()
                .and_then(|q| q.client_id.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            let loc = locale(cx).id().to_string();

            upgrade.on_upgrade(move |mut socket| async move {
                let mut rx = room.subscribe();
                let init = room.join(client_id.clone(), user.id.clone(), user.email.clone(), false);
                if let Ok(json) = serde_json::to_string(&init)
                    && socket.send(Message::Text(json.into())).await.is_err()
                {
                    room.leave(&client_id);
                    return;
                }

                loop {
                    tokio::select! {
                        incoming = socket.recv() => {
                            match incoming {
                                Some(Ok(Message::Text(txt))) => {
                                    if let Ok(client_msg) = serde_json::from_str::<ClientMessage>(&txt) {
                                        match client_msg {
                                            ClientMessage::Update { blocks } => {
                                                if room.can_write(&user.id, false) {
                                                    room.apply_client_blocks(&client_id, blocks, &loc);
                                                }
                                            }
                                            ClientMessage::Cursor { block_id } => {
                                                room.update_cursor(&client_id, block_id);
                                            }
                                            ClientMessage::Ping => {}
                                        }
                                    }
                                }
                                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                                _ => {}
                            }
                        }
                        broadcast_msg = rx.recv() => {
                            match broadcast_msg {
                                Ok(ServerMessage::AccessChanged { .. }) => {
                                    match hub_handle.verify_access(&doc_id, Some(&user.id), None) {
                                        Some(editable) => {
                                            let msg = ServerMessage::AccessChanged { editable };
                                            if let Ok(json) = serde_json::to_string(&msg)
                                                && socket.send(Message::Text(json.into())).await.is_err()
                                            {
                                                break;
                                            }
                                        }
                                        None => {
                                            if let Ok(json) = serde_json::to_string(&ServerMessage::Revoked) {
                                                let _ = socket.send(Message::Text(json.into())).await;
                                            }
                                            break;
                                        }
                                    }
                                }
                                Ok(msg) => {
                                    let is_revoked = matches!(msg, ServerMessage::Revoked);
                                    if let Ok(json) = serde_json::to_string(&msg)
                                        && socket.send(Message::Text(json.into())).await.is_err()
                                    {
                                        break;
                                    }
                                    if is_revoked {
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
            collab::ServerMessage,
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
                let init = room.join(
                    client_id.clone(),
                    "public".to_string(),
                    "Reader".to_string(),
                    true,
                );
                if let Ok(json) = serde_json::to_string(&init)
                    && socket.send(Message::Text(json.into())).await.is_err()
                {
                    room.leave(&client_id);
                    return;
                }

                loop {
                    tokio::select! {
                        incoming = socket.recv() => {
                            match incoming {
                                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                                _ => {}
                            }
                        }
                        broadcast_msg = rx.recv() => {
                            match broadcast_msg {
                                Ok(ServerMessage::Presence { .. }) => {}
                                Ok(ServerMessage::AccessChanged { .. }) => {
                                    if hub_handle
                                        .verify_access(&doc_id, None, Some(&tok))
                                        .is_none()
                                    {
                                        if let Ok(json) = serde_json::to_string(&ServerMessage::Revoked) {
                                            let _ = socket.send(Message::Text(json.into())).await;
                                        }
                                        break;
                                    }
                                }
                                Ok(msg) => {
                                    let is_revoked = matches!(msg, ServerMessage::Revoked);
                                    if let Ok(json) = serde_json::to_string(&msg)
                                        && socket.send(Message::Text(json.into())).await.is_err()
                                    {
                                        break;
                                    }
                                    if is_revoked {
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
