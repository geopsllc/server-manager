//! systemd over D-Bus (org.freedesktop.systemd1.Manager).

use std::collections::HashMap;

use anyhow::Result;
use proto::{Unit, UnitAction};
use tokio::sync::OnceCell;
use zbus::Connection;
use zbus::zvariant::OwnedObjectPath;

const DEST: &str = "org.freedesktop.systemd1";
const PATH: &str = "/org/freedesktop/systemd1";
const IFACE: &str = "org.freedesktop.systemd1.Manager";

static BUS: OnceCell<Connection> = OnceCell::const_new();

async fn bus() -> Result<&'static Connection> {
    Ok(BUS.get_or_try_init(Connection::system).await?)
}

type RawUnit = (String, String, String, String, String, String, OwnedObjectPath, u32, String, OwnedObjectPath);

pub async fn list_units() -> Result<Vec<Unit>> {
    let conn = bus().await?;
    let reply = conn.call_method(Some(DEST), PATH, Some(IFACE), "ListUnits", &()).await?;
    let raw: Vec<RawUnit> = reply.body().deserialize()?;

    let reply = conn.call_method(Some(DEST), PATH, Some(IFACE), "ListUnitFiles", &()).await?;
    let files: Vec<(String, String)> = reply.body().deserialize()?;
    let file_state: HashMap<String, String> = files
        .into_iter()
        .filter_map(|(path, state)| Some((path.rsplit('/').next()?.to_string(), state)))
        .collect();

    let mut units: Vec<Unit> = raw
        .into_iter()
        .map(|(name, description, load_state, active_state, sub_state, ..)| Unit {
            file_state: file_state.get(&name).cloned(),
            name,
            description,
            load_state,
            active_state,
            sub_state,
            failure: None,
        })
        .collect();
    units.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(units)
}

pub async fn unit_action(unit: &str, action: UnitAction) -> Result<()> {
    let conn = bus().await?;
    let call = |method: &'static str| async move {
        conn.call_method(Some(DEST), PATH, Some(IFACE), method, &(unit, "replace")).await
    };
    match action {
        UnitAction::Start => drop(call("StartUnit").await?),
        UnitAction::Stop => drop(call("StopUnit").await?),
        UnitAction::Restart => drop(call("RestartUnit").await?),
        UnitAction::Reload => drop(call("ReloadUnit").await?),
        UnitAction::Enable => {
            conn.call_method(Some(DEST), PATH, Some(IFACE), "EnableUnitFiles", &(vec![unit], false, false))
                .await?;
            conn.call_method(Some(DEST), PATH, Some(IFACE), "Reload", &()).await?;
        }
        UnitAction::ResetFailed => {
            conn.call_method(Some(DEST), PATH, Some(IFACE), "ResetFailedUnit", &(unit,)).await?;
        }
        UnitAction::Disable => {
            conn.call_method(Some(DEST), PATH, Some(IFACE), "DisableUnitFiles", &(vec![unit], false)).await?;
            conn.call_method(Some(DEST), PATH, Some(IFACE), "Reload", &()).await?;
        }
    }
    Ok(())
}

pub async fn reset_all_failed() -> Result<()> {
    bus().await?.call_method(Some(DEST), PATH, Some(IFACE), "ResetFailed", &()).await?;
    Ok(())
}
