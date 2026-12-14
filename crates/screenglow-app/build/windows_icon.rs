//! Converts a multi-resolution `.ico` file into a Win32 resource file (`.res`) with one icon
//! group, without a resource compiler.
//!
//! MSVC `link.exe` and `lld-link` both accept `.res` files as linker inputs, so the icon is
//! embedded the same way natively and when cross-compiling with cargo-xwin, which ships no
//! `rc.exe` or `llvm-rc`. Each image of the icon file becomes an `RT_ICON` resource
//! (PNG-compressed images stay PNG) and the directory becomes the `RT_GROUP_ICON` resource
//! that Explorer and `LoadImageW` read.

/// `RT_ICON`: one image of an icon.
pub(crate) const RT_ICON: u16 = 3;
/// `RT_GROUP_ICON`: the directory of an icon's images.
pub(crate) const RT_GROUP_ICON: u16 = 14;

/// `MOVEABLE | DISCARDABLE`, as resource compilers mark icon images.
const ICON_FLAGS: u16 = 0x1010;
/// `MOVEABLE | PURE | DISCARDABLE`, as resource compilers mark icon groups.
const GROUP_FLAGS: u16 = 0x1030;
/// Language-neutral resources are found first whatever the user's language.
const LANGUAGE_NEUTRAL: u16 = 0;

/// One image of an icon file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct IconImage<'a> {
    /// Width in pixels; 0 means 256.
    pub(crate) width: u8,
    /// Height in pixels; 0 means 256.
    pub(crate) height: u8,
    pub(crate) color_count: u8,
    pub(crate) planes: u16,
    pub(crate) bit_count: u16,
    /// The image itself: a PNG stream or a DIB without its file header.
    pub(crate) data: &'a [u8],
}

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

/// Reads the images of an `.ico` file.
pub(crate) fn parse_ico(bytes: &[u8]) -> Result<Vec<IconImage<'_>>, String> {
    if u16_at(bytes, 0) != Some(0) || u16_at(bytes, 2) != Some(1) {
        return Err("not an icon file".to_owned());
    }
    let count = usize::from(u16_at(bytes, 4).ok_or("truncated icon header")?);
    if count == 0 {
        return Err("the icon file has no images".to_owned());
    }
    (0..count)
        .map(|index| {
            let entry = 6 + index * 16;
            let field = |offset: usize| bytes.get(entry + offset).copied();
            let truncated = || format!("truncated directory entry {index}");
            let size = u32_at(bytes, entry + 8).ok_or_else(truncated)?;
            let offset = u32_at(bytes, entry + 12).ok_or_else(truncated)?;
            let start = usize::try_from(offset).map_err(|error| error.to_string())?;
            let end = start
                .checked_add(usize::try_from(size).map_err(|error| error.to_string())?)
                .ok_or_else(truncated)?;
            Ok(IconImage {
                width: field(0).ok_or_else(truncated)?,
                height: field(1).ok_or_else(truncated)?,
                color_count: field(2).ok_or_else(truncated)?,
                planes: u16_at(bytes, entry + 4).ok_or_else(truncated)?,
                bit_count: u16_at(bytes, entry + 6).ok_or_else(truncated)?,
                data: bytes
                    .get(start..end)
                    .filter(|data| !data.is_empty())
                    .ok_or_else(|| format!("image {index} lies outside the file"))?,
            })
        })
        .collect()
}

/// Appends one resource with ordinal type and name, padded to a 4-byte boundary.
fn push_resource(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) -> Result<(), String> {
    let size = u32::try_from(data.len()).map_err(|error| error.to_string())?;
    out.extend(size.to_le_bytes()); // DataSize
    out.extend(32_u32.to_le_bytes()); // HeaderSize
    out.extend([0xFF, 0xFF]); // TYPE: an ordinal follows
    out.extend(kind.to_le_bytes());
    out.extend([0xFF, 0xFF]); // NAME: an ordinal follows
    out.extend(name.to_le_bytes());
    out.extend(0_u32.to_le_bytes()); // DataVersion
    out.extend(flags.to_le_bytes()); // MemoryFlags
    out.extend(LANGUAGE_NEUTRAL.to_le_bytes()); // LanguageId
    out.extend(0_u32.to_le_bytes()); // Version
    out.extend(0_u32.to_le_bytes()); // Characteristics
    out.extend(data);
    out.resize(out.len().next_multiple_of(4), 0);
    Ok(())
}

/// A `.res` file with every image as `RT_ICON` 1..=n and their directory as `RT_GROUP_ICON`
/// `group_id`.
pub(crate) fn resource_file(images: &[IconImage<'_>], group_id: u16) -> Result<Vec<u8>, String> {
    let count = u16::try_from(images.len()).map_err(|error| error.to_string())?;
    // A 32-bit resource file starts with an empty resource of type 0 and name 0.
    let mut out = Vec::new();
    push_resource(&mut out, 0, 0, 0, &[])?;
    let mut group = Vec::with_capacity(6 + images.len() * 14);
    group.extend(0_u16.to_le_bytes()); // reserved
    group.extend(1_u16.to_le_bytes()); // type: icon
    group.extend(count.to_le_bytes());
    for (image, id) in images.iter().zip(1_u16..) {
        push_resource(&mut out, RT_ICON, id, ICON_FLAGS, image.data)?;
        group.extend([image.width, image.height, image.color_count, 0]);
        group.extend(image.planes.to_le_bytes());
        group.extend(image.bit_count.to_le_bytes());
        let size = u32::try_from(image.data.len()).map_err(|error| error.to_string())?;
        group.extend(size.to_le_bytes());
        group.extend(id.to_le_bytes());
    }
    push_resource(&mut out, RT_GROUP_ICON, group_id, GROUP_FLAGS, &group)?;
    Ok(out)
}
