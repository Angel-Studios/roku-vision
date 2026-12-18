//! Selection rules for devices, snapshots, firmware, and run ownership.

use std::fmt::Display;

use crate::{Device, DeviceType, Error, ErrorKind, Firmware, Result, Snapshot, UserId};

/// Ownership category of a device run relative to the current user and host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunClass {
    /// This host recorded the run identifier.
    Owned,
    /// The current user started the run on another host.
    User,
    /// Another user started the run.
    Foreign,
}

/// Classify a run by its creator and local host record.
pub fn classify_run(
    creator_id: &UserId,
    user_id: &UserId,
    recorded_by_this_host: bool,
) -> RunClass {
    if recorded_by_this_host {
        RunClass::Owned
    } else if creator_id.same_user(user_id) {
        RunClass::User
    } else {
        RunClass::Foreign
    }
}

/// Select one device by numeric ID first, then by exact name.
pub fn select_device<'a>(devices: &'a [Device], query: &str) -> Result<&'a Device> {
    let query = trim_query(query)?;

    if let Ok(id) = query.parse::<i64>()
        && let Some(device) = devices.iter().find(|d| d.id.0 == id)
    {
        return Ok(device);
    }

    let matches: Vec<&Device> = devices.iter().filter(|d| d.name == query).collect();
    match matches.as_slice() {
        [] => Err(Error::new(
            ErrorKind::NotFound,
            format!("no device has the ID or name '{query}'"),
        )),
        [only] => Ok(only),
        many => {
            let ids = join_ids(many.iter().map(|d| d.id));
            Err(Error::new(
                ErrorKind::Ambiguous,
                format!("two or more devices have the name '{query}' (IDs: {ids}); give an ID"),
            ))
        }
    }
}

/// Select one snapshot by `live`, then by numeric ID, then by exact name.
pub fn select_snapshot<'a>(snapshots: &'a [Snapshot], query: &str) -> Result<&'a Snapshot> {
    let query = trim_query(query)?;

    if query.eq_ignore_ascii_case("live") {
        let live: Vec<&Snapshot> = snapshots.iter().filter(|s| s.live).collect();
        return match live.as_slice() {
            [] => Err(Error::new(ErrorKind::NotFound, "no live snapshot exists")),
            [only] => Ok(only),
            many => {
                let ids = join_ids(many.iter().map(|s| s.id));
                Err(Error::new(
                    ErrorKind::Ambiguous,
                    format!("two or more live snapshots exist (IDs: {ids}); give an ID"),
                ))
            }
        };
    }

    if let Ok(id) = query.parse::<i64>()
        && let Some(snapshot) = snapshots.iter().find(|s| s.id.0 == id)
    {
        return Ok(snapshot);
    }

    let matches: Vec<&Snapshot> = snapshots
        .iter()
        .filter(|s| s.name.as_deref() == Some(query))
        .collect();
    match matches.as_slice() {
        [] => Err(Error::new(
            ErrorKind::NotFound,
            format!("no snapshot has the ID or name '{query}'"),
        )),
        [only] => Ok(only),
        many => {
            let ids = join_ids(many.iter().map(|s| s.id));
            Err(Error::new(
                ErrorKind::Ambiguous,
                format!("two or more snapshots have the name '{query}' (IDs: {ids}); give an ID"),
            ))
        }
    }
}

/// Select one firmware item by ID, display name, or version family.
///
/// When `device_type` is `Some`, this function removes items of other device types first.
/// Inside a family, the highest numeric `b<digits>` build number wins.
pub fn select_firmware<'a>(
    firmware: &'a [Firmware],
    query: &str,
    device_type: Option<DeviceType>,
) -> Result<&'a Firmware> {
    let query = trim_query(query)?;

    let candidates: Vec<&Firmware> = firmware
        .iter()
        .filter(|fw| device_type.is_none_or(|dt| fw.device_type == dt))
        .collect();

    let by_id: Vec<&Firmware> = candidates
        .iter()
        .copied()
        .filter(|fw| fw.firmware_version_id.0 == query)
        .collect();
    if !by_id.is_empty() {
        return single_firmware(query, &by_id);
    }

    let by_name: Vec<&Firmware> = candidates
        .iter()
        .copied()
        .filter(|fw| {
            fw.display_name
                .as_deref()
                .is_some_and(|name| name.eq_ignore_ascii_case(query))
        })
        .collect();
    if !by_name.is_empty() {
        return single_firmware(query, &by_name);
    }

    let query_family = strip_leading_v(query);
    let family_matches: Vec<(&Firmware, Option<u64>)> = candidates
        .iter()
        .copied()
        .filter_map(|fw| {
            let name = fw.display_name.as_deref()?;
            let first_word = name.split_whitespace().next()?;
            if strip_leading_v(first_word).eq_ignore_ascii_case(query_family) {
                Some((fw, build_number(name)))
            } else {
                None
            }
        })
        .collect();

    if let Some(best_build) = family_matches.iter().map(|(_, build)| *build).max() {
        let winners: Vec<&Firmware> = family_matches
            .into_iter()
            .filter(|(_, build)| *build == best_build)
            .map(|(fw, _)| fw)
            .collect();
        return single_firmware(query, &winners);
    }

    Err(Error::new(
        ErrorKind::NotFound,
        format!("no firmware matches '{query}'"),
    ))
}

fn trim_query(query: &str) -> Result<&str> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        Err(Error::new(
            ErrorKind::Invalid,
            "the selection query is empty",
        ))
    } else {
        Ok(trimmed)
    }
}

fn strip_leading_v(text: &str) -> &str {
    text.strip_prefix(['v', 'V']).unwrap_or(text)
}

fn build_number(display_name: &str) -> Option<u64> {
    display_name.split_whitespace().find_map(|word| {
        let digits = word.strip_prefix('b')?;
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse::<u64>().ok()
    })
}

fn single_firmware<'a>(query: &str, matches: &[&'a Firmware]) -> Result<&'a Firmware> {
    match matches {
        [only] => Ok(only),
        many => {
            let ids = join_ids(many.iter().map(|fw| &fw.firmware_version_id));
            Err(Error::new(
                ErrorKind::Ambiguous,
                format!("two or more firmware items match '{query}' (IDs: {ids}); give an ID"),
            ))
        }
    }
}

fn join_ids<I, T>(ids: I) -> String
where
    I: IntoIterator<Item = T>,
    T: Display,
{
    ids.into_iter()
        .map(|id| id.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::{RunClass, classify_run, select_device, select_firmware, select_snapshot};
    use crate::{
        Device, DeviceId, DeviceType, ErrorKind, Firmware, FirmwareId, Snapshot, SnapshotId, UserId,
    };

    fn make_device(id: i64, name: &str) -> Device {
        Device {
            id: DeviceId(id),
            name: name.to_owned(),
            device_type: DeviceType::Tv,
            created_at: "2026-01-01T00:00:00Z".to_owned(),
            status: None,
            account_name: None,
            firmware_version_display_name: None,
            firmware_version_id: None,
            last_snapshot_id: None,
            last_snapshot_name: None,
            note: None,
            properties: None,
            running_device: None,
            serial_number: None,
            snapshots: Vec::new(),
        }
    }

    fn make_snapshot(id: i64, name: Option<&str>, live: bool) -> Snapshot {
        Snapshot {
            id: SnapshotId(id),
            base: false,
            live,
            created_at: "2026-01-01T00:00:00Z".to_owned(),
            name: name.map(str::to_owned),
            note: None,
            parent_id: None,
            properties: None,
            ready: Some(true),
            started_at: None,
            children: Vec::new(),
            firmware_version_display_name: None,
            firmware_version_id: None,
        }
    }

    fn make_firmware(id: &str, display_name: Option<&str>, device_type: DeviceType) -> Firmware {
        Firmware {
            firmware_version_id: FirmwareId(id.to_owned()),
            display_name: display_name.map(str::to_owned),
            device_type,
        }
    }

    #[test]
    fn device_selection_rules() {
        let devices = vec![
            make_device(10, "alpha"),
            make_device(20, "10"),
            make_device(30, "999"),
            make_device(40, "dup"),
            make_device(50, "dup"),
        ];

        assert_eq!(select_device(&devices, " 10 ").unwrap().id, DeviceId(10));
        assert_eq!(select_device(&devices, "alpha").unwrap().id, DeviceId(10));
        assert_eq!(select_device(&devices, "999").unwrap().id, DeviceId(30));

        let missing = select_device(&devices, "ALPHA").unwrap_err();
        assert_eq!(missing.kind(), ErrorKind::NotFound);
        assert_eq!(missing.message(), "no device has the ID or name 'ALPHA'");

        let dup = select_device(&devices, "dup").unwrap_err();
        assert_eq!(dup.kind(), ErrorKind::Ambiguous);
        assert!(dup.message().contains("40"));
        assert!(dup.message().contains("50"));

        let empty = select_device(&devices, "   ").unwrap_err();
        assert_eq!(empty.kind(), ErrorKind::Invalid);
    }

    #[test]
    fn snapshot_selection_rules() {
        let snapshots = vec![
            make_snapshot(1, Some("base"), false),
            make_snapshot(2, None, true),
            make_snapshot(3, Some("clean"), false),
            make_snapshot(4, Some("clean"), false),
        ];

        assert_eq!(
            select_snapshot(&snapshots, "live").unwrap().id,
            SnapshotId(2)
        );
        assert_eq!(
            select_snapshot(&snapshots, "LIVE").unwrap().id,
            SnapshotId(2)
        );
        assert_eq!(select_snapshot(&snapshots, "1").unwrap().id, SnapshotId(1));
        assert_eq!(
            select_snapshot(&snapshots, "base").unwrap().id,
            SnapshotId(1)
        );

        let dup = select_snapshot(&snapshots, "clean").unwrap_err();
        assert_eq!(dup.kind(), ErrorKind::Ambiguous);
        assert!(dup.message().contains("3"));
        assert!(dup.message().contains("4"));

        let no_live =
            select_snapshot(&[make_snapshot(1, Some("base"), false)], "live").unwrap_err();
        assert_eq!(no_live.kind(), ErrorKind::NotFound);

        let two_live = select_snapshot(
            &[make_snapshot(1, None, true), make_snapshot(2, None, true)],
            "live",
        )
        .unwrap_err();
        assert_eq!(two_live.kind(), ErrorKind::Ambiguous);
    }

    #[test]
    fn firmware_selection_rules() {
        let list = vec![
            make_firmware("fw-none", None, DeviceType::Tv),
            make_firmware("fw-old", Some("v16.1.4 b900"), DeviceType::Tv),
            make_firmware("fw-new", Some("v16.1.4 b1213"), DeviceType::Tv),
            make_firmware("fw-nobuild", Some("v16.1.4 beta"), DeviceType::Tv),
            make_firmware("fw-stb", Some("v16.1.4 b500"), DeviceType::Stb),
            make_firmware("fw-dup-a", Some("v15.0.0 b100"), DeviceType::Tv),
            make_firmware("fw-dup-b", Some("v15.0.0 b100"), DeviceType::Tv),
            make_firmware("fw-bare-a", Some("v14.0.0"), DeviceType::Tv),
            make_firmware("fw-bare-b", Some("v14.0.0"), DeviceType::Tv),
        ];

        assert_eq!(
            select_firmware(&list, "fw-none", None)
                .unwrap()
                .firmware_version_id,
            FirmwareId("fw-none".to_owned())
        );
        assert_eq!(
            select_firmware(&list, "V16.1.4 B900", None)
                .unwrap()
                .firmware_version_id,
            FirmwareId("fw-old".to_owned())
        );
        assert_eq!(
            select_firmware(&list, "v16.1.4", Some(DeviceType::Tv))
                .unwrap()
                .firmware_version_id,
            FirmwareId("fw-new".to_owned())
        );
        assert_eq!(
            select_firmware(&list, "16.1.4", Some(DeviceType::Tv))
                .unwrap()
                .firmware_version_id,
            FirmwareId("fw-new".to_owned())
        );
        assert_eq!(
            select_firmware(&list, "V16.1.4", Some(DeviceType::Stb))
                .unwrap()
                .firmware_version_id,
            FirmwareId("fw-stb".to_owned())
        );

        let dup_build = select_firmware(&list, "15.0.0", Some(DeviceType::Tv)).unwrap_err();
        assert_eq!(dup_build.kind(), ErrorKind::Ambiguous);
        assert!(dup_build.message().contains("fw-dup-a"));
        assert!(dup_build.message().contains("fw-dup-b"));

        let dup_nobuild = select_firmware(&list, "14.0.0", Some(DeviceType::Tv)).unwrap_err();
        assert_eq!(dup_nobuild.kind(), ErrorKind::Ambiguous);

        let missing = select_firmware(&list, "99.0.0", None).unwrap_err();
        assert_eq!(missing.kind(), ErrorKind::NotFound);

        let wrong_type = select_firmware(&list, "fw-none", Some(DeviceType::Stb)).unwrap_err();
        assert_eq!(wrong_type.kind(), ErrorKind::NotFound);
    }

    #[test]
    fn run_classification() {
        let user = UserId("00000000-0000-4000-8000-abcdef123456".to_owned());
        let same_upper = UserId("00000000-0000-4000-8000-ABCDEF123456".to_owned());
        let other = UserId("00000000-0000-4000-8000-000000000000".to_owned());

        assert_eq!(classify_run(&other, &user, true), RunClass::Owned);
        assert_eq!(classify_run(&same_upper, &user, false), RunClass::User);
        assert_eq!(classify_run(&other, &user, false), RunClass::Foreign);
    }
}
