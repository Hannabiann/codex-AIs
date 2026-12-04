//! KS `with` supplies a fallback receiver, not another lexical scope.
use super::*;

impl Runtime<'_> {
    pub(super) fn enter_with(&mut self, receiver: Value) -> Result<(), Fault> {
        if matches!(
            receiver,
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::Decimal(_)
        ) {
            return Err(Fault::api(7002, "Type mismatch"));
        }
        self.with_objects.push(receiver);
        Ok(())
    }

    pub(super) fn name_for_call(&self, name: &str) -> Result<(Value, Option<Value>), Fault> {
        if let Some(value) = self.get_binding(name)? {
            return Ok((value, None));
        }
        let Some(receiver) = self.with_objects.last() else {
            return Ok((Value::Null, None));
        };
        let value = self.member_for_call(receiver.clone(), name.into())?;
        // Document/array dispatch does not bind script functions stored on them.
        let context = if matches!(
            (&value, receiver),
            (
                Value::Function(_),
                Value::Array(_)
                    | Value::Document(..)
                    | Value::EditDocument(_)
                    | Value::TempDocument(_)
            )
        ) {
            None
        } else {
            Some(receiver.clone())
        };
        Ok((value, context))
    }

    pub(super) fn with_has_property(&self, receiver: &Value, name: &str) -> Result<bool, Fault> {
        if let Some(properties) = receiver.document_properties() {
            return Ok(document_instance::builtin(name) || properties.borrow().contains_key(name));
        }
        match receiver {
            Value::Object(o) | Value::ReadOnlyObject(o) | Value::Application(o) => {
                Ok(Self::property(o, name)?.is_some())
            }
            Value::Array(o) | Value::Arguments(o) => Ok(o.borrow().contains_key(name)),
            Value::Function(f) => Ok(Self::property(&f.properties, name)?.is_some()),
            _ => Ok(!matches!(
                self.member(receiver.clone(), name.into())?,
                Value::Null
            )),
        }
    }
}
