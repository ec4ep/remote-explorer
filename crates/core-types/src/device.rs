/// Device roles from D3. Conflict priority is explicit, never enum ordering.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum DeviceKind {
    Ubuntu,
    Windows,
    Android,
}

impl DeviceKind {
    /// D3: Ubuntu wins concurrent conflicts over Windows, then Android.
    /// Equal roles do not outrank each other.
    pub const fn outranks(self, other: Self) -> bool {
        self.rank() > other.rank()
    }

    const fn rank(self) -> u8 {
        match self {
            Self::Ubuntu => 3,
            Self::Windows => 2,
            Self::Android => 1,
        }
    }

    /// Stable label for conflict names and logs; changing it breaks D3.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ubuntu => "ubuntu",
            Self::Windows => "windows",
            Self::Android => "android",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn priority_is_explicit_and_irreflexive() {
        let kinds = [DeviceKind::Ubuntu, DeviceKind::Windows, DeviceKind::Android];
        for (left_index, left) in kinds.iter().enumerate() {
            for (right_index, right) in kinds.iter().enumerate() {
                assert_eq!(left.outranks(*right), left_index < right_index);
            }
        }
    }

    #[test]
    fn labels_match_existing_conflict_contract() {
        assert_eq!(DeviceKind::Ubuntu.label(), "ubuntu");
        assert_eq!(DeviceKind::Windows.label(), "windows");
        assert_eq!(DeviceKind::Android.label(), "android");
    }

    #[test]
    fn kind_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<DeviceKind>();
    }
}
