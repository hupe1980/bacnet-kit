//! Points the application declares, and the priority slots of commandable ones.
use crate::{EngineeringUnits, ObjectIdentifier, ObjectType, StatusFlags};

/// The present value of a point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointValue {
    Analog(f32),
    /// `true` is active.
    Binary(bool),
    /// The first state is 1.
    State(u32),
}

/// The 16 priority slots of a commandable point. Slot 1 wins over slot 16.
///
/// The application owns them, so it decides whether commands survive a restart.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Slots(pub(super) [Option<PointValue>; 16]);
impl Slots {
    pub const fn new() -> Self {
        Self([None; 16])
    }
    /// The command at `priority` (1-16).
    pub fn get(&self, priority: u8) -> Option<PointValue> {
        *self.0.get(usize::from(priority).checked_sub(1)?)?
    }
    fn winner(&self) -> Option<PointValue> {
        self.0.iter().copied().flatten().next()
    }
}

/// One object served by a [`Device`](super::Device).
#[derive(Debug)]
pub struct Point<'a> {
    pub(super) object: ObjectIdentifier,
    pub(super) name: &'a str,
    /// For a commandable point this is Relinquish_Default.
    pub(super) value: PointValue,
    pub(super) units: EngineeringUnits,
    pub(super) texts: &'a [&'a str],
    pub(super) slots: Option<&'a mut Slots>,
    fault: bool,
    out_of_service: bool,
}
impl<'a> Point<'a> {
    fn new(kind: ObjectType, instance: u32, name: &'a str, value: PointValue) -> Self {
        Self {
            // An impossible instance becomes the wildcard, which Device::new refuses.
            object: ObjectIdentifier::new(kind, instance.min(ObjectIdentifier::MAX_INSTANCE))
                .expect("the instance is in range"),
            name,
            value,
            units: EngineeringUnits::NO_UNITS,
            texts: &[],
            slots: None,
            fault: false,
            out_of_service: false,
        }
    }
    pub fn analog_input(instance: u32, name: &'a str, value: f32, units: EngineeringUnits) -> Self {
        let value = PointValue::Analog(value);
        Self {
            units,
            ..Self::new(ObjectType::ANALOG_INPUT, instance, name, value)
        }
    }
    /// An analog value. Add [`Point::commandable`] to accept commands.
    pub fn analog_value(instance: u32, name: &'a str, value: f32, units: EngineeringUnits) -> Self {
        let value = PointValue::Analog(value);
        Self {
            units,
            ..Self::new(ObjectType::ANALOG_VALUE, instance, name, value)
        }
    }
    /// An output starts at `default` and returns to it when no slot is set.
    pub fn analog_output(
        instance: u32,
        name: &'a str,
        default: f32,
        units: EngineeringUnits,
        slots: &'a mut Slots,
    ) -> Self {
        let value = PointValue::Analog(default);
        Self {
            units,
            ..Self::new(ObjectType::ANALOG_OUTPUT, instance, name, value).commandable(slots)
        }
    }
    pub fn binary_input(instance: u32, name: &'a str, active: bool) -> Self {
        let value = PointValue::Binary(active);
        Self::new(ObjectType::BINARY_INPUT, instance, name, value)
    }
    /// A binary value. Add [`Point::commandable`] to accept commands.
    pub fn binary_value(instance: u32, name: &'a str, active: bool) -> Self {
        let value = PointValue::Binary(active);
        Self::new(ObjectType::BINARY_VALUE, instance, name, value)
    }
    pub fn binary_output(
        instance: u32,
        name: &'a str,
        default: bool,
        slots: &'a mut Slots,
    ) -> Self {
        let value = PointValue::Binary(default);
        Self::new(ObjectType::BINARY_OUTPUT, instance, name, value).commandable(slots)
    }
    /// `texts` names every state, starting with state 1.
    pub fn multi_state_input(
        instance: u32,
        name: &'a str,
        state: u32,
        texts: &'a [&'a str],
    ) -> Self {
        let value = PointValue::State(state);
        Self::new(ObjectType::MULTI_STATE_INPUT, instance, name, value).texts(texts)
    }
    /// A multi-state value. Add [`Point::commandable`] to accept commands.
    pub fn multi_state_value(
        instance: u32,
        name: &'a str,
        state: u32,
        texts: &'a [&'a str],
    ) -> Self {
        let value = PointValue::State(state);
        Self::new(ObjectType::MULTI_STATE_VALUE, instance, name, value).texts(texts)
    }
    pub fn multi_state_output(
        instance: u32,
        name: &'a str,
        default: u32,
        texts: &'a [&'a str],
        slots: &'a mut Slots,
    ) -> Self {
        let value = PointValue::State(default);
        Self::new(ObjectType::MULTI_STATE_OUTPUT, instance, name, value)
            .texts(texts)
            .commandable(slots)
    }
    /// Names for the states. A binary point needs the inactive text, then the active text.
    pub fn texts(mut self, texts: &'a [&'a str]) -> Self {
        self.texts = texts;
        self
    }
    /// Accept commands into `slots`. The declared value becomes the default.
    /// Every single command still needs the application's consent.
    pub fn commandable(mut self, slots: &'a mut Slots) -> Self {
        self.slots = Some(slots);
        self
    }

    pub fn object(&self) -> ObjectIdentifier {
        self.object
    }
    /// The effective value: the highest-priority command, or the declared value.
    pub fn value(&self) -> PointValue {
        self.slots
            .as_ref()
            .and_then(|slots| slots.winner())
            .unwrap_or(self.value)
    }
    /// Publish a new measurement. For a commandable point this changes the
    /// default. Returns `false`, without effect, for a value of another kind or
    /// an unknown state.
    pub fn set(&mut self, value: PointValue) -> bool {
        let fits = self.accepts(value);
        if fits {
            self.value = value;
        }
        fits
    }
    /// Report the value as unreliable.
    pub fn set_fault(&mut self, fault: bool) {
        self.fault = fault;
    }
    pub fn fault(&self) -> bool {
        self.fault
    }
    /// Report the value as disconnected from the physical point.
    pub fn set_out_of_service(&mut self, out_of_service: bool) {
        self.out_of_service = out_of_service;
    }
    pub(super) fn out_of_service(&self) -> bool {
        self.out_of_service
    }
    pub(super) fn status(&self) -> StatusFlags {
        let mut flags = StatusFlags::empty();
        flags.set(StatusFlags::FAULT, self.fault);
        flags.set(StatusFlags::OUT_OF_SERVICE, self.out_of_service);
        flags
    }

    pub(super) fn accepts(&self, value: PointValue) -> bool {
        match (self.value, value) {
            (PointValue::Analog(_), PointValue::Analog(v)) => v.is_finite(),
            (PointValue::Binary(_), PointValue::Binary(_)) => true,
            (PointValue::State(_), PointValue::State(n)) => {
                n >= 1 && n as usize <= self.texts.len()
            }
            _ => false,
        }
    }
    pub(super) fn consistent(&self) -> bool {
        let input = matches!(
            self.object.object_type(),
            ObjectType::ANALOG_INPUT | ObjectType::BINARY_INPUT | ObjectType::MULTI_STATE_INPUT
        );
        let texts = match self.value {
            PointValue::Analog(_) => self.texts.is_empty(),
            PointValue::Binary(_) => matches!(self.texts.len(), 0 | 2),
            PointValue::State(_) => !self.texts.is_empty(),
        };
        let slots = self
            .slots
            .as_ref()
            .is_none_or(|s| !input && s.0.iter().flatten().all(|v| self.accepts(*v)));
        self.object.instance_number() != ObjectIdentifier::WILDCARD_INSTANCE
            && !self.name.is_empty()
            && self.accepts(self.value)
            && texts
            && slots
    }
}
