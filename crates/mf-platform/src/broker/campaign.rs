use super::*;
use mf_wire::record::Pin;
fn lookup(db: &Connection, id: u128) -> Result<Pin> {
    let campaign = id.to_le_bytes();
    db.query_row(
        "SELECT content,generation,valid FROM campaign WHERE id=?",
        [campaign],
        |r| {
            Ok(Pin {
                campaign: Some(campaign.to_vec()),
                content: Some(r.get(0)?),
                generation: Some(r.get::<_, i64>(1)? as u64),
                valid: Some(r.get(2)?),
            })
        },
    )
    .optional()?
    .ok_or(Error::NotFound)
}
impl Broker {
    /// Pin the content of a cell. A retry gives back the same pin while it is
    /// valid, also when the cell has moved on.
    pub fn pin_campaign(&mut self, c: Call, id: u128, cell: u64, expected: Cell) -> Result<Pin> {
        let mut entry = Entry::new("pin campaign", Some(c), &id.to_le_bytes())
            .with(cell.to_le_bytes())
            .with(expected.generation.to_le_bytes());
        if let Some(object) = expected.object {
            entry = entry.with(object.as_bytes());
        }
        self.write(c, Right::Promote, &entry, |db| {
            check(db, c, Right::Read)?;
            if let Some(pin) = repeated::<Pin>(db, c, &entry, "Done")? {
                return if lookup(db, id)?.valid() {
                    Ok(pin)
                } else {
                    Err(Error::Conflict)
                };
            }
            let object = expected.object.ok_or(Error::Conflict)?;
            if current(db, cell)? != expected
                || db.execute(
                    "INSERT OR IGNORE INTO campaign VALUES(?,?,?,1)",
                    params![
                        id.to_le_bytes(),
                        object.as_bytes(),
                        expected.generation as i64
                    ],
                )? != 1
            {
                return Err(Error::Conflict);
            }
            lookup(db, id)
        })
    }
    pub fn campaign(&self, c: Call, id: u128) -> Result<Pin> {
        self.ready()?;
        self.logged(
            c,
            "campaign",
            &fresh()?,
            &id.to_le_bytes(),
            check(&self.store.db, c, Right::Read).and_then(|_| lookup(&self.store.db, id)),
        )
    }
    pub fn invalidate(&mut self, c: Call, id: u128) -> Result<()> {
        let entry = Entry::new("invalidate campaign", Some(c), &id.to_le_bytes());
        self.write(c, Right::Cancel, &entry, |db| {
            if db.execute("UPDATE campaign SET valid=0 WHERE id=?", [id.to_le_bytes()])? != 1 {
                return Err(Error::NotFound);
            }
            Ok(())
        })
    }
    /// Admit one work under a valid pin. A retry admits nothing and gives back
    /// the pin which the work keeps.
    pub fn start_under(&mut self, c: Call, id: u128, work: u64) -> Result<Pin> {
        let entry = Entry::new("start work", Some(c), &work.to_le_bytes()).with(id.to_le_bytes());
        self.write(c, Right::Execute, &entry, |db| {
            check(db, c, Right::Read)?;
            if let Some(pin) = repeated(db, c, &entry, "Done")? {
                return Ok(pin);
            }
            let pin = lookup(db, id)?;
            if !pin.valid()
                || db.execute(
                    "INSERT OR IGNORE INTO campaign_work VALUES(?,?)",
                    params![work as i64, id.to_le_bytes()],
                )? != 1
            {
                return Err(Error::Conflict);
            }
            Ok(pin)
        })
    }
    pub fn running_pin(&self, c: Call, work: u64) -> Result<Pin> {
        self.ready()?;
        let db = &self.store.db;
        self.logged(
            c,
            "running pin",
            &fresh()?,
            &work.to_le_bytes(),
            check(db, c, Right::Read).and_then(|_| {
                let id = db
                    .query_row(
                        "SELECT campaign FROM campaign_work WHERE work=?",
                        [work as i64],
                        |r| r.get(0),
                    )
                    .optional()?
                    .ok_or(Error::NotFound)?;
                let mut pin = lookup(db, u128::from_le_bytes(id))?;
                // Report validity at the time of admission. New work always reads campaign.
                pin.valid = Some(true);
                Ok(pin)
            }),
        )
    }
}
