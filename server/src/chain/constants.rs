//! Every address is lowercase hex with the 0x prefix; so are addresses in the DB.
use crate::types::Dex;

pub const UNI_V2_FACTORY: &str = "0xdf38f24fe153761634be942f9d859f3dba857e95";
pub const UNI_V3_FACTORY: &str = "0x4b2ab38dbf28d31d467aa8993f6c2585981d6804";
pub const V4_POOL_MANAGER: &str = "0x360e68faccca8ca495c1b759fd9eee466db9fb32";
pub const POTATO_V2_FACTORY: &str = "0x630db8e822805c82ca40a54dae02dd5ac31f7fcf";

pub const T_V2_PAIR_CREATED: &str = "0x0d3648bd0f6ba80134a33ba9275ac585d9d315f0ad8355cddefde31afa28d0e9";
pub const T_V3_POOL_CREATED: &str = "0x783cca1c0412dd0d695e784568c96da2e9c22ff989357a2e8b1d9b2b4e6b7118";
pub const T_V4_INITIALIZE: &str = "0xdd466e674ea557f56295e2d0218a125ea4b4f0f6f3307b95f85e6110838d6438";
pub const T_V4_MODIFY: &str = "0xf208f4912782fd25c7f114ca3723a2d5dd6f3bcc3ac8db5af63baa85f711d5ec";
pub const T_V2_SWAP: &str = "0xd78ad95fa46c994b6551d0da85fc275fe613ce37657fb8d5e3d130840159d822";
pub const T_V2_SYNC: &str = "0x1c411e9a96e071241c2f21f7726b17ae89e3cab4c78be50e062b03a9fffbbad1";
pub const T_V3_SWAP: &str = "0xc42079f94a6350d7e6235f29174924f928cc2ac818eb64fed8004e115fbcca67";
pub const T_V4_SWAP: &str = "0x40e9cecb9f5f1f1c5b9c97dec2917b7ee92e57ba5563708daca94dd84ad7112f";
/// Of our own contract, contracts/src/XscanBoost.sol. Asked for only when BOOST_CONTRACT is set, so not part of TOPICS.
pub const T_BOOSTED: &str = "0x5bc277f123189e58865edca1ddf0e9c8a4252cf0d97cdc8bbd84d6278655124e";
pub const TOPICS: [&str; 8] =
    [T_V2_PAIR_CREATED, T_V3_POOL_CREATED, T_V4_INITIALIZE, T_V4_MODIFY, T_V2_SWAP, T_V2_SYNC, T_V3_SWAP, T_V4_SWAP];

/// WOKB/USDT0 V3 pool (0.05%) used for the OKB price. token0 = USDT0 (6), token1 = WOKB (18).
pub const OKB_PRICE_POOL: &str = "0xe3be6a0137f1b0602fc1a4841686f43b340a5082";
pub const NATIVE: &str = "0x0000000000000000000000000000000000000000";
pub const WOKB: &str = "0xe538905cf8410324e03a5a23c1c177a474d59b2b";

pub struct Quote {
    pub address: &'static str,
    pub decimals: u8,
    pub is_okb: bool,
}
pub const QUOTES: [Quote; 6] = [
    Quote { address: NATIVE, decimals: 18, is_okb: true },
    Quote { address: WOKB, decimals: 18, is_okb: true },
    Quote { address: "0x779ded0c9e1022225f8e0630b35a9b54be713736", decimals: 6, is_okb: false },
    Quote { address: "0x74b7f16337b8972027f6196a17a631ac6de26d22", decimals: 6, is_okb: false },
    Quote { address: "0x4ae46a509f6b1d9056937ba4500cb143933d2dc8", decimals: 6, is_okb: false },
    Quote { address: "0x1e4a5963abfd975d8c9021ce480b42188849d41d", decimals: 6, is_okb: false },
];
pub fn quote(address: &str) -> Option<&'static Quote> {
    QUOTES.iter().find(|q| q.address == address)
}

/// The factory or manager that may create a pool, and the DEX it stands for.
pub fn trusted_creator(address: &str) -> Option<Dex> {
    match address {
        UNI_V2_FACTORY => Some(Dex::UniV2),
        UNI_V3_FACTORY => Some(Dex::UniV3),
        V4_POOL_MANAGER => Some(Dex::UniV4),
        POTATO_V2_FACTORY => Some(Dex::PotatoV2),
        _ => None,
    }
}
