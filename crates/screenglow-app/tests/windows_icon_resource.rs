//! The icon resource that `build.rs` links into `screenglow.exe`, checked on every host: the
//! `.res` file must carry each image of the supplied `.ico` unchanged and a group directory
//! that points at them.

#[path = "../build/windows_icon.rs"]
mod windows_icon;

use windows_icon::{RT_GROUP_ICON, RT_ICON};

const ICO: &[u8] = include_bytes!("../../../assets/icons/screenglow.ico");

/// One resource of a `.res` file: type, name, flags, language and data.
struct Resource<'a> {
    kind: u16,
    name: u16,
    flags: u16,
    language: u16,
    data: &'a [u8],
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().expect("two bytes"))
}

fn u32_at(bytes: &[u8], offset: usize) -> usize {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("four bytes")) as usize
}

/// Splits a `.res` file whose resources all use ordinal types and names.
fn resources(bytes: &[u8]) -> Vec<Resource<'_>> {
    let mut resources = Vec::new();
    let mut offset = 0;
    while offset < bytes.len() {
        assert_eq!(offset % 4, 0, "resources start on a 4-byte boundary");
        let size = u32_at(bytes, offset);
        assert_eq!(u32_at(bytes, offset + 4), 32, "header size");
        assert_eq!(u16_at(bytes, offset + 8), 0xFFFF, "ordinal type");
        assert_eq!(u16_at(bytes, offset + 12), 0xFFFF, "ordinal name");
        let start = offset + 32;
        resources.push(Resource {
            kind: u16_at(bytes, offset + 10),
            name: u16_at(bytes, offset + 14),
            flags: u16_at(bytes, offset + 20),
            language: u16_at(bytes, offset + 22),
            data: &bytes[start..start + size],
        });
        offset = (start + size).next_multiple_of(4);
    }
    assert_eq!(offset, bytes.len(), "no trailing bytes");
    resources
}

#[test]
fn the_resource_holds_every_supplied_image_and_one_group() {
    let images = windows_icon::parse_ico(ICO).expect("the supplied icon parses");
    let widths: Vec<u8> = images.iter().map(|image| image.width).collect();
    assert_eq!(widths, [16, 24, 32, 48, 64, 128, 0], "0 stands for 256");
    assert!(
        images
            .iter()
            .all(|image| image.bit_count == 32 && image.data.starts_with(b"\x89PNG"))
    );

    let bytes = windows_icon::resource_file(&images, 1).expect("resource file");
    let resources = resources(&bytes);
    let (empty, rest) = resources.split_first().expect("resources");
    assert_eq!(
        (empty.kind, empty.name, empty.data.len()),
        (0, 0, 0),
        "32-bit .res signature"
    );
    let (group, icons) = rest.split_last().expect("group");
    assert_eq!(icons.len(), images.len());
    for ((resource, image), id) in icons.iter().zip(&images).zip(1_u16..) {
        assert_eq!((resource.kind, resource.name), (RT_ICON, id));
        assert_eq!(resource.data, image.data, "image {id} is embedded unchanged");
        assert_eq!((resource.flags, resource.language), (0x1010, 0));
    }

    assert_eq!((group.kind, group.name, group.flags), (RT_GROUP_ICON, 1, 0x1030));
    let directory = group.data;
    assert_eq!((u16_at(directory, 0), u16_at(directory, 2)), (0, 1));
    assert_eq!(usize::from(u16_at(directory, 4)), images.len());
    assert_eq!(directory.len(), 6 + 14 * images.len());
    for (index, image) in images.iter().enumerate() {
        let entry = &directory[6 + 14 * index..6 + 14 * (index + 1)];
        assert_eq!(entry[0..3], [image.width, image.height, image.color_count]);
        assert_eq!(u16_at(entry, 6), 32, "bits per pixel");
        assert_eq!(u32_at(entry, 8), image.data.len());
        assert_eq!(usize::from(u16_at(entry, 12)), index + 1, "points at RT_ICON");
    }
}

#[test]
fn malformed_icon_files_are_rejected() {
    assert!(windows_icon::parse_ico(b"").is_err());
    assert!(
        windows_icon::parse_ico(&[0, 0, 2, 0, 1, 0]).is_err(),
        "a cursor file"
    );
    assert!(windows_icon::parse_ico(&[0, 0, 1, 0, 0, 0]).is_err(), "no images");
    assert!(windows_icon::parse_ico(&ICO[..40]).is_err(), "truncated images");
}
