//! Small bounds-checked wire encoding/decoding helpers shared by the mock transports.

pub(super) fn read_i32_be(bytes: &[u8], offset: usize) -> Option<i32> {
    let end = offset.checked_add(4)?;
    let arr: [u8; 4] = bytes.get(offset..end)?.try_into().ok()?;
    Some(i32::from_be_bytes(arr))
}

pub(super) fn read_u16_be(bytes: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let arr: [u8; 2] = bytes.get(offset..end)?.try_into().ok()?;
    Some(u16::from_be_bytes(arr))
}

pub(super) fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let arr: [u8; 2] = bytes.get(offset..end)?.try_into().ok()?;
    Some(u16::from_le_bytes(arr))
}

pub(super) fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let arr: [u8; 4] = bytes.get(offset..end)?.try_into().ok()?;
    Some(u32::from_le_bytes(arr))
}

pub(super) fn write_c_str(dst: &mut [u8], offset: usize, max_copy: usize, text: &str) {
    let bytes = text.as_bytes();
    let copy_len = bytes.len().min(max_copy);
    if let Some(src) = bytes.get(..copy_len) {
        write_slice(dst, offset, src);
    }
    if let Some(nul_pos) = offset.checked_add(copy_len) {
        if let Some(slot) = dst.get_mut(nul_pos) {
            *slot = 0;
        }
    }
}

pub(super) fn write_slice(dst: &mut [u8], offset: usize, src: &[u8]) {
    if let Some(slot) = offset
        .checked_add(src.len())
        .and_then(|end| dst.get_mut(offset..end))
    {
        slot.copy_from_slice(src);
    }
}
