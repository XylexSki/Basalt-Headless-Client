//! Sends the client brand and settings the moment the configuration phase
//! starts.
//!
//! Azalea sends them from a system that runs a frame later. When a server
//! finishes configuration within the same batch of packets (fast local
//! servers do), that system finds the configuration phase already over and
//! the packets are never sent, so the server never learns the client's
//! brand, view distance, skin layers or locale.

use azalea::{
    ClientInformation, InConfigState,
    app::{App, Plugin},
    buf::AzBuf,
    connection::RawConnection,
    ecs::prelude::*,
    protocol::packets::config::{
        s_client_information::ServerboundClientInformation,
        s_custom_payload::ServerboundCustomPayload,
    },
};
use std::collections::HashSet;

use tracing::warn;

/// Replaces Azalea's `BrandPlugin` and `ClientInformationPlugin`.
pub struct JoinInfoPlugin;

impl Plugin for JoinInfoPlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(send_join_info);
    }
}

fn send_join_info(
    add: On<Add, InConfigState>,
    // clients that already sent it: vanilla only sends the brand after
    // login, not again when a proxy reconfigures the connection
    mut sent: Local<HashSet<Entity>>,
    mut query: Query<(&mut RawConnection, Option<&ClientInformation>)>,
    config: Option<Res<super::stealth::StealthConfig>>,
) {
    let entity = add.entity;
    let Ok((mut conn, info)) = query.get_mut(entity) else {
        return;
    };
    let information = config
        .map(|c| c.client_information())
        .or_else(|| info.cloned())
        .unwrap_or_default();
    if !sent.insert(entity) {
        return;
    }
    let mut brand = Vec::new();
    if "vanilla".to_owned().azalea_write(&mut brand).is_err() {
        return;
    }
    if let Err(e) = conn.write(ServerboundCustomPayload {
        identifier: "brand".into(),
        data: brand.into(),
    }) {
        warn!("couldn't send the client brand: {e}");
    }
    if let Err(e) = conn.write(ServerboundClientInformation { information }) {
        warn!("couldn't send the client settings: {e}");
    }
}
