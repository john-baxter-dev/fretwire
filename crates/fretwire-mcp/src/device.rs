use crate::{
    document::{self, Result},
    install::{Device, Identity},
};
use fretwire_core::Session;

pub struct UsbDevice<'a>(pub &'a mut Session);
impl Device for UsbDevice<'_> {
    fn check_floor(&self) -> Result<()> {
        if self.0.device().name != "Helix Floor" {
            return Err("Guarded installation currently supports Helix Floor only".into());
        }
        Ok(())
    }
    fn read_slot(&mut self, setlist: i64, slot: i64) -> Result<Option<Vec<u8>>> {
        self.0
            .read_preset_at(setlist, slot)
            .map_err(|e| e.to_string())
    }
    fn current(&mut self) -> Result<(Identity, Vec<u8>)> {
        let raw = self.0.read_preset_raw().map_err(|e| e.to_string())?;
        let id = self
            .0
            .last_identity()
            .ok_or("No settled current identity")?;
        let identity = Identity {
            setlist: id.bank,
            slot: id.index,
            name: id.name.clone(),
            snapshot: id.snapshot,
        };
        let after = self
            .0
            .read_identity()
            .map_err(|e| e.to_string())?
            .ok_or("Current identity unavailable")?;
        if after.bank != identity.setlist
            || after.index != identity.slot
            || after.name != identity.name
            || after.snapshot != identity.snapshot
        {
            return Err("Preset changed during read; retry planning".into());
        }
        Ok((identity, raw))
    }
    fn stage(
        &mut self,
        setlist: i64,
        slot: i64,
        raw: &[u8],
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<u8>> {
        let preset = self
            .0
            .catalog()
            .load_preset(raw)
            .map_err(|e| e.to_string())?;
        if self.0.device_matches_preset(&preset) != Some(true) {
            return Err("Source device does not match Floor".into());
        }
        if is_cancelled() {
            return Err("Installation cancelled before destination navigation".into());
        }
        self.0.clear_history();
        self.0
            .goto_preset(setlist, slot)
            .map_err(|e| e.to_string())?;
        let (id, _) = self.current()?;
        if id.setlist != setlist || id.slot != slot {
            return Err("Destination selection did not settle; refusing write".into());
        }
        let blob = document::parse(raw)?.to_blob();
        if is_cancelled() {
            return Err("Installation cancelled before staging write".into());
        }
        self.0.write_preset(blob).map_err(|e| e.to_string())?;
        let (after, buffer) = self.current()?;
        if after.setlist != setlist || after.slot != slot {
            return Err("Device selection changed while staging".into());
        }
        Ok(buffer)
    }
    fn save(
        &mut self,
        setlist: i64,
        slot: i64,
        name: &str,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<()> {
        let id = self
            .0
            .read_identity()
            .map_err(|e| e.to_string())?
            .ok_or("Identity unavailable before save")?;
        if id.bank != setlist || id.index != slot {
            return Err("Device selection changed before save".into());
        }
        if is_cancelled() {
            return Err("Installation cancelled before save write".into());
        }
        self.0
            .save_preset(setlist, slot, name)
            .map_err(|e| e.to_string())
    }
    fn names(&mut self, setlist: i64) -> Result<Vec<(i64, String)>> {
        Ok(self
            .0
            .list_presets_in(setlist)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|(i, n)| (i as i64, n))
            .collect())
    }
    fn select(&mut self, id: &Identity, is_cancelled: &dyn Fn() -> bool) -> Result<()> {
        restore_selection(self, id, is_cancelled)
    }
}

trait SelectionControl {
    fn goto(&mut self, id: &Identity, is_cancelled: &dyn Fn() -> bool) -> Result<()>;
    fn identity(&mut self) -> Result<Identity>;
    fn snapshot(&mut self, snapshot: i64, is_cancelled: &dyn Fn() -> bool) -> Result<()>;
}

impl SelectionControl for UsbDevice<'_> {
    fn goto(&mut self, id: &Identity, is_cancelled: &dyn Fn() -> bool) -> Result<()> {
        if is_cancelled() {
            return Err("Installation cancelled before restoring selection".into());
        }
        self.0.clear_history();
        self.0
            .goto_preset(id.setlist, id.slot)
            .map_err(|e| e.to_string())
    }
    fn identity(&mut self) -> Result<Identity> {
        self.current().map(|(id, _)| id)
    }
    fn snapshot(&mut self, snapshot: i64, is_cancelled: &dyn Fn() -> bool) -> Result<()> {
        if is_cancelled() {
            return Err("Installation cancelled before restoring snapshot".into());
        }
        self.0.set_snapshot(snapshot).map_err(|e| e.to_string())
    }
}

fn restore_selection(
    device: &mut impl SelectionControl,
    expected: &Identity,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    device.goto(expected, is_cancelled)?;
    let actual = device.identity()?;
    if actual == *expected {
        return Ok(());
    }
    if actual.setlist != expected.setlist
        || actual.slot != expected.slot
        || actual.name != expected.name
    {
        return Err("Original preset did not settle".into());
    }
    if let Some(snapshot) = expected.snapshot {
        device.snapshot(snapshot, is_cancelled)?;
    }
    if device.identity()? != *expected {
        return Err("Original snapshot did not settle".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Selection {
        after_goto: Identity,
        snapshot_calls: usize,
        reject_snapshot: bool,
    }
    impl SelectionControl for Selection {
        fn goto(&mut self, _: &Identity, _: &dyn Fn() -> bool) -> Result<()> {
            Ok(())
        }
        fn identity(&mut self) -> Result<Identity> {
            Ok(self.after_goto.clone())
        }
        fn snapshot(&mut self, snapshot: i64, _: &dyn Fn() -> bool) -> Result<()> {
            self.snapshot_calls += 1;
            if self.reject_snapshot {
                return Err("device code -3".into());
            }
            self.after_goto.snapshot = Some(snapshot);
            Ok(())
        }
    }
    fn original() -> Identity {
        Identity {
            setlist: 2,
            slot: 28,
            name: "Saved Preset".into(),
            snapshot: Some(3),
        }
    }
    #[test]
    fn already_restored_snapshot_needs_no_rejected_command() {
        let mut device = Selection {
            after_goto: original(),
            snapshot_calls: 0,
            reject_snapshot: true,
        };
        assert!(restore_selection(&mut device, &original(), &|| false).is_ok());
        assert_eq!(device.snapshot_calls, 0);
    }
    #[test]
    fn changed_snapshot_is_restored_and_checked() {
        let mut id = original();
        id.snapshot = Some(0);
        let mut device = Selection {
            after_goto: id,
            snapshot_calls: 0,
            reject_snapshot: false,
        };
        assert!(restore_selection(&mut device, &original(), &|| false).is_ok());
        assert_eq!(device.snapshot_calls, 1);
        assert_eq!(device.after_goto, original());
    }
    #[test]
    fn rejected_required_snapshot_remains_an_error() {
        let mut id = original();
        id.snapshot = Some(0);
        let mut device = Selection {
            after_goto: id,
            snapshot_calls: 0,
            reject_snapshot: true,
        };
        assert!(restore_selection(&mut device, &original(), &|| false).is_err());
        assert_eq!(device.snapshot_calls, 1);
    }
    #[test]
    fn wrong_preset_prevents_snapshot_write() {
        let mut id = original();
        id.slot = 43;
        let mut device = Selection {
            after_goto: id,
            snapshot_calls: 0,
            reject_snapshot: false,
        };
        assert!(restore_selection(&mut device, &original(), &|| false).is_err());
        assert_eq!(device.snapshot_calls, 0);
    }
}
