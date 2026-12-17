//! Execution of List.Find with a restriction and/or a KS progress function.
//! Unrestricted calls with no callback retain the lazy, index-backed path.
use super::*;
use crate::ks::shared_cell::LocalCell;

type Handle = Rc<LocalCell<RecordList>>;
type Callback = Rc<super::super::Function>;

impl RecordList {
    // Membership and intermediate ranks must remain private until the cursor
    // publishes them. No guard on the live List may cross a call back into KS.
    fn selection(&self) -> Self {
        Self {
            scope: self.scope,
            area: self.area,
            order: None,
            conditions: self.conditions.clone(),
            condition_error: self.condition_error,
            literal_substrings: self.literal_substrings.clone(),
            query_all: true,
            ids: ListIds::new(None),
        }
    }
}

impl Runtime<'_> {
    fn find_notify(
        &mut self,
        callback: &Callback,
        found: usize,
        read: usize,
        total: usize,
    ) -> Result<(), Fault> {
        crate::execution::check()?;
        self.invoke_values(
            callback.clone(),
            &[
                Value::integer(found as i64),
                Value::integer(read as i64),
                Value::integer(total as i64),
            ],
            None,
            "List.Find".into(),
        )?;
        Ok(())
    }

    // For a small source list, restrict the DB4 query itself instead of
    // materializing an entire area and only then discarding unrelated OIDs.
    fn find_selection(
        &self,
        source: &RecordList,
        within: Option<&[u32]>,
    ) -> Result<Vec<u32>, Fault> {
        let Some(ids) = within else {
            return self.list_ids(source);
        };
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        if source.conditions.is_empty() {
            let mut accepted = Vec::with_capacity(ids.len());
            let host = self
                .dbhost
                .as_ref()
                .ok_or("List requires database")?
                .borrow();
            for &id in ids {
                crate::execution::check()?;
                if host
                    .metadata(source.scope, id)?
                    .is_some_and(|m| source.area == u16::MAX || m.area == source.area)
                {
                    accepted.push(id);
                }
            }
            return Ok(accepted);
        }
        let mut query = source.selection();
        if ids.len() <= 4096 && query.context().is_none() {
            let keys = ids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
            query.conditions.push(ListCondition {
                attr: 0,
                operation: None,
                detail: ConditionDetail::Plain,
                sql: format!("OID IN ({keys})"),
            });
            return self.list_ids(&query);
        }
        let mut matched = self.list_ids(source)?;
        let allowed: HashSet<_> = ids.iter().copied().collect();
        matched.retain(|id| allowed.contains(id));
        Ok(matched)
    }

    pub(in crate::ks::runtime) fn find_list(
        &mut self,
        list: &Handle,
        values: &[Value],
    ) -> Result<Value, Fault> {
        let mut within = match values.first() {
            Some(Value::List(other)) => Some(self.list_ids(&other.borrow())?),
            None | Some(Value::Null) => None,
            _ => return Err(Fault::api(7002, "")),
        };
        {
            let current = list.borrow();
            let members = current.ids.borrow();
            if let Some(existing) = members.as_ref() {
                let Some(restriction) = within.as_mut() else {
                    return Ok(Value::Null);
                };
                let allowed: HashSet<_> = existing.iter().copied().collect();
                restriction.retain(|id| allowed.contains(id));
            }
        }
        let callback = match values.get(1) {
            None | Some(Value::Null) => None,
            Some(Value::Function(f)) => Some(f.clone()),
            _ => {
                *list.borrow().ids.borrow_mut() = Some(Vec::new());
                return Err(Fault::api(7002, ""));
            }
        };
        if within.is_none() && callback.is_none() {
            let mut current = list.borrow_mut();
            current.query_all = true;
            if !self.defer_topic_filters || !current.deferred_filter() {
                self.list_ids(&current)?;
            }
            return Ok(Value::Null);
        }
        let selection = list.borrow().selection();
        if let Some(ids) = &mut within {
            ids.sort_unstable();
            ids.dedup();
        }
        // An aborted search is still an executed search. Expose the prefix
        // already found; a subsequent Find() without new conditions is a no-op.
        *list.borrow().ids.borrow_mut() = Some(Vec::new());
        let found = if let Some(cb) = callback
            .as_ref()
            .filter(|_| !selection.conditions.is_empty())
        {
            self.find_with_progress(list, &selection, within.as_deref(), cb)?
        } else {
            self.find_selection(&selection, within.as_deref())?
        };
        let current = list.borrow();
        let ranks = selection.ids.ranks.borrow_mut().take();
        self.store_selection(&current, found, ranks.is_some())?;
        *current.ids.ranks.borrow_mut() = ranks;
        Ok(Value::Null)
    }

    fn find_with_progress(
        &mut self,
        list: &Handle,
        selection: &RecordList,
        within: Option<&[u32]>,
        cb: &Callback,
    ) -> Result<Vec<u32>, Fault> {
        let schema = self
            .dbhost
            .as_ref()
            .ok_or("List requires database")?
            .borrow()
            .schema(selection.scope)?;
        let Some(area) = schema.areas.get(&selection.area) else {
            return Ok(Vec::new());
        };
        let mut indexed = selection.selection();
        indexed.conditions.clear();
        let mut deferred = Vec::new();
        for cond in &selection.conditions {
            let indexed_field = area
                .fields
                .get(&cond.attr)
                .is_some_and(|field| field.flags & 1 != 0);
            let link = matches!(&cond.detail, ConditionDetail::Links(_));
            if !(indexed_field && link && cond.operation == Some(0)) {
                self.find_notify(cb, 0, 0, 0)?;
                self.find_notify(cb, 0, 0, 0)?;
            }
            if matches!(cond.detail, ConditionDetail::Empty)
                || (cond.attr != 0 && !indexed_field)
                || (matches!(cond.detail, ConditionDetail::Substring)
                    && within.is_some_and(|ids| ids.len() < 10))
            {
                deferred.push(cond);
            } else {
                indexed.conditions.push(cond.clone());
            }
        }
        if deferred.is_empty() {
            return self.find_selection(selection, within);
        }
        indexed
            .literal_substrings
            .retain(|(field, _, _)| indexed.conditions.iter().any(|c| c.attr == *field));
        let mut candidates = self.find_selection(&indexed, within)?;
        // Empty fields are tested by reading the remaining records below 41
        // candidates. With a usable key, larger sets can be subtracted directly.
        if candidates.len() >= 41 {
            deferred.retain(|c| {
                if matches!(c.detail, ConditionDetail::Empty)
                    && area.fields.get(&c.attr).is_some_and(|f| f.flags & 1 != 0)
                {
                    indexed.conditions.push((*c).clone());
                    false
                } else {
                    true
                }
            });
            if deferred.is_empty() {
                return self.find_selection(selection, within);
            }
            if indexed
                .conditions
                .iter()
                .any(|c| matches!(c.detail, ConditionDetail::Empty))
            {
                *indexed.ids.borrow_mut() = None;
                candidates = self.find_selection(&indexed, Some(&candidates))?;
            }
        }
        let only_empty = deferred
            .iter()
            .all(|c| matches!(c.detail, ConditionDetail::Empty));
        let matches = if only_empty {
            None
        } else {
            Some(
                self.find_selection(selection, Some(&candidates))?
                    .into_iter()
                    .collect::<HashSet<_>>(),
            )
        };
        let total = candidates.len();
        let mut accepted = Vec::new();
        for (read, oid) in candidates.into_iter().enumerate() {
            self.find_notify(cb, accepted.len(), read, total)?;
            let keep = if let Some(matched) = &matches {
                matched.contains(&oid)
            } else {
                let doc = self.read_document(oid, selection.scope)?;
                deferred
                    .iter()
                    .all(|c| !doc.fields.iter().any(|f| f.id == c.attr))
            };
            if keep {
                accepted.push(oid);
                list.borrow()
                    .ids
                    .borrow_mut()
                    .get_or_insert_with(Vec::new)
                    .push(oid);
            }
        }
        Ok(accepted)
    }
}
