/// Maximum number of live panel slots per tab.
pub const MAX_CAPACITY: usize = 25;

const SLOT_MASK: u32 = (1 << MAX_CAPACITY) - 1;

fn slot_mask(slots: &[usize]) -> u32 {
    slots
        .iter()
        .copied()
        .filter(|&slot| slot < MAX_CAPACITY)
        .fold(0, |mask, slot| mask | (1 << slot))
}

/// Returns unoccupied slot numbers in ascending order.
pub fn free_layout_slots(occupied: &[usize]) -> impl Iterator<Item = usize> {
    let mut available = SLOT_MASK & !slot_mask(occupied);
    std::iter::from_fn(move || {
        let slot = first_slot(available)?;
        available &= available - 1;
        Some(slot)
    })
}

/// Reuses a role's original slot when available. Otherwise, prefers the first
/// gap that is free of both live panels and pending recovery roles.
#[must_use]
pub fn choose_layout_slot(
    occupied: &[usize],
    reserved: &[usize],
    preferred: Option<usize>,
) -> Option<usize> {
    let available = SLOT_MASK & !slot_mask(occupied);
    if let Some(slot) =
        preferred.filter(|&slot| slot < MAX_CAPACITY && available & (1 << slot) != 0)
    {
        return Some(slot);
    }
    first_slot(available & !slot_mask(reserved)).or_else(|| first_slot(available))
}

fn first_slot(mask: u32) -> Option<usize> {
    (mask != 0).then(|| mask.trailing_zeros() as usize)
}
