//! Local interface suggestions only. Neither discovery packets nor a route
//! probe are necessary to offer an explicit listening address.
use std::net::Ipv4Addr;

fn private_addresses(rows: impl Iterator<Item = (u32, u16)>) -> Vec<String> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{MIB_IPADDR_DELETED, MIB_IPADDR_DISCONNECTED};
    let mut result = rows.filter(|(_, flags)| {
        u32::from(*flags) & (MIB_IPADDR_DELETED | MIB_IPADDR_DISCONNECTED) == 0
    }).map(|(word, _)| Ipv4Addr::from(word.to_ne_bytes()))
        .filter(Ipv4Addr::is_private).collect::<Vec<_>>();
    result.sort_unstable();
    result.dedup();
    result.into_iter().take(32).map(|ip| ip.to_string()).collect()
}

#[cfg(not(test))]
pub(super) fn local() -> Vec<String> {
    use std::mem::{offset_of, size_of};
    use windows_sys::Win32::{
        Foundation::ERROR_INSUFFICIENT_BUFFER,
        NetworkManagement::IpHelper::{GetIpAddrTable, MIB_IPADDRROW_XP, MIB_IPADDRTABLE},
    };
    let mut size = 0;
    // SAFETY: A null table requests the required buffer size only.
    if unsafe { GetIpAddrTable(std::ptr::null_mut(), &mut size, 0) } != ERROR_INSUFFICIENT_BUFFER
        || !(4..=1024 * 1024).contains(&size) { return vec![]; }
    let capacity = size;
    let mut storage = vec![MIB_IPADDRTABLE::default(); (size as usize).div_ceil(size_of::<MIB_IPADDRTABLE>())];
    let ptr = storage.as_mut_ptr();
    // SAFETY: The allocation is aligned and covers at least capacity bytes.
    if unsafe { GetIpAddrTable(ptr, &mut size, 0) } != 0 || size > capacity { return vec![]; }
    let offset = offset_of!(MIB_IPADDRTABLE, table);
    let count = storage[0].dwNumEntries as usize;
    if count > (size as usize).saturating_sub(offset) / size_of::<MIB_IPADDRROW_XP>() {
        return vec![];
    }
    // SAFETY: The API returns a contiguous flexible array with the layout
    // above. All rows fit the initialized storage, which remains live.
    let rows = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>().add(offset).cast::<MIB_IPADDRROW_XP>(), count) };
    private_addresses(rows.iter().map(|row| (row.dwAddr, row.wType)))
}

#[cfg(test)]
pub(super) fn local() -> Vec<String> {
    private_addresses(std::iter::empty())
}

#[test]
fn only_unique_active_private_addresses_are_suggested_in_network_order() {
    let entries = [
        ([192,168,5,6], 0), ([192,168,5,6], 0), ([127,0,0,1], 0), ([10,2,3,4], 0),
        ([10,2,3,5], 8), ([10,2,3,6], 64), ([8,8,8,8], 0), ([169,254,1,1], 0),
    ];
    assert_eq!(private_addresses(entries.into_iter().map(|(ip, f)| (u32::from_ne_bytes(ip), f))),
        ["10.2.3.4", "192.168.5.6"]);
}
