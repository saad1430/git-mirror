//! Is the current internet connection metered (a limited data plan, a phone hotspot, ...)?

/// True when Windows says the connection has a data cost. Anything unknown counts as not metered.
#[cfg(windows)]
pub fn is_metered() -> bool {
    use windows::Networking::Connectivity::{NetworkCostType, NetworkInformation};
    let check = || -> windows::core::Result<bool> {
        let cost = NetworkInformation::GetInternetConnectionProfile()?.GetConnectionCost()?;
        let kind = cost.NetworkCostType()?;
        Ok(matches!(kind, NetworkCostType::Fixed | NetworkCostType::Variable) || cost.OverDataLimit().unwrap_or(false))
    };
    check().unwrap_or(false)
}

#[cfg(not(windows))]
pub fn is_metered() -> bool {
    false
}
