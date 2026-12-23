//! Merchant category codes (MCC) and the groups they fall into.

use core::fmt;

/// A merchant category code (MCC, ISO 18245): the four digits that say what kind of
/// business took a payment, such as `5411` for a grocery store or `5912` for a pharmacy.
///
/// The bank sends it as a number in statements (`mcc` is the code the bank uses,
/// `originalMcc` the one the merchant's acquirer sent). `Mcc` wraps the number and
/// [`category`](Self::category) puts it into a [`Category`], a group meant for reports
/// ("groceries", "fuel", "restaurants") instead of the hundreds of codes.
///
/// Any number is accepted, listed in ISO 18245 or not; the bank does send codes outside
/// the standard's list, and decoding must not fail because of one.
///
/// # Examples
///
/// ```
/// use monobank_types::{Category, Mcc};
///
/// let grocery = Mcc::new(5411);
/// assert_eq!(grocery.category(), Category::Groceries);
/// assert_eq!(grocery.code(), 5411);
///
/// // Codes are four digits; `Display` pads them, so `742` (veterinary services) reads
/// // as the standard writes it.
/// assert_eq!(Mcc::new(742).to_string(), "0742");
///
/// // A code outside every group.
/// assert_eq!(Mcc::new(7450).category(), Category::Unknown);
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[doc(alias = "mcc")]
#[doc(alias = "originalMcc")]
pub struct Mcc(u16);

impl Mcc {
    /// Wraps a merchant category code. Every number is accepted.
    #[must_use]
    pub const fn new(code: u16) -> Self {
        Self(code)
    }

    /// The code as the bank sends it: `5411`.
    #[must_use]
    pub const fn code(self) -> u16 {
        self.0
    }

    /// The group of this code, for reports and filters.
    ///
    /// The groups are those of the Go SDK: pragmatic buckets for personal finance, not
    /// the whole of ISO 18245, so a code outside them is [`Category::Unknown`]. Single
    /// codes are matched before the ranges that contain them (grocery stores `5411` are
    /// [`Category::Groceries`], not [`Category::Retail`]). The Go SDK's ranges left
    /// 7300-7799 and 8100-8199 unassigned and put the personal services of 7210-7299
    /// under lodging; here every code that ISO 18245 lists in those blocks has a group.
    ///
    /// | Category | Codes |
    /// |---|---|
    /// | [`Agriculture`](Category::Agriculture) | 1-1499 |
    /// | [`ContractedServices`](Category::ContractedServices) | 1500-2999, 7210-7299 personal services (laundry, barbers, funerals), 7600-7699 repair shops |
    /// | [`Transport`](Category::Transport) | 3000-3299 airlines, 3300-3499 car rental, 4000-4799, 7500-7599 vehicle rental, parking and car services |
    /// | [`Hotels`](Category::Hotels) | 3500-3999 lodging, 7000-7209 (hotels, timeshares, camps) |
    /// | [`Telecom`](Category::Telecom) | 4812, 4813, 4814, 4816, 4821, 4899 |
    /// | [`MoneyTransfer`](Category::MoneyTransfer) | 4829 |
    /// | [`Utilities`](Category::Utilities) | 4900-4999 |
    /// | [`Retail`](Category::Retail) | 5000-5599 and 5700-5999, except the rows below |
    /// | [`Groceries`](Category::Groceries) | 5411, 5422, 5441, 5451, 5462, 5499 |
    /// | [`Fuel`](Category::Fuel) | 5541, 5542, 5552, 5983 |
    /// | [`Clothing`](Category::Clothing) | 5600-5699 |
    /// | [`Restaurants`](Category::Restaurants) | 5811-5814 |
    /// | [`Financial`](Category::Financial) | 6000-6999 |
    /// | [`Entertainment`](Category::Entertainment) | 7800-7999 |
    /// | [`Health`](Category::Health) | 8000-8099, and from the retail range 5122, 5292, 5912 (pharmacies), 5975, 5976 |
    /// | [`Education`](Category::Education) | 8200-8299 |
    /// | [`ProfessionalServices`](Category::ProfessionalServices) | 7300-7399 business services, 8100-8199 legal, 8300-8999, except 8398 |
    /// | [`Charity`](Category::Charity) | 8398 |
    /// | [`Government`](Category::Government) | 9000-9999 |
    /// | [`Unknown`](Category::Unknown) | everything else: 0, 4800-4899 except those above, 7400-7499, 7700-7799, 10000 and up |
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_types::{Category, Mcc};
    ///
    /// assert_eq!(Mcc::new(3100).category(), Category::Transport); // airline
    /// assert_eq!(Mcc::new(3700).category(), Category::Hotels);    // lodging
    /// assert_eq!(Mcc::new(5912).category(), Category::Health);    // pharmacy
    /// assert_eq!(Mcc::new(5812).category(), Category::Restaurants);
    /// assert_eq!(Mcc::new(5300).category(), Category::Retail);
    /// assert_eq!(Mcc::new(7523).category(), Category::Transport); // parking
    /// assert_eq!(Mcc::new(7210).category(), Category::ContractedServices); // laundry
    /// ```
    #[must_use]
    pub const fn category(self) -> Category {
        match self.0 {
            // Single codes first: each sits inside a wider range below, or in a gap.
            5122 | 5292 | 5912 | 5975 | 5976 => Category::Health,
            4829 => Category::MoneyTransfer,
            4812 | 4813 | 4814 | 4816 | 4821 | 4899 => Category::Telecom,
            5411 | 5422 | 5441 | 5451 | 5462 | 5499 => Category::Groceries,
            5541 | 5542 | 5552 | 5983 => Category::Fuel,
            5811..=5814 => Category::Restaurants,
            8398 => Category::Charity,
            // Ranges. 3000-3499 (airlines, car rental) come before the lodging range.
            1..=1499 => Category::Agriculture,
            // 7210-7299: laundry, barbers, funerals; 7600-7699: repair shops.
            1500..=2999 | 7210..=7299 | 7600..=7699 => Category::ContractedServices,
            // 7500-7599: renting a vehicle (7512), parking (7523), car wash, towing.
            3000..=3499 | 4000..=4799 | 7500..=7599 => Category::Transport,
            // 7000-7209: hotels (7011), timeshares, camps. 7210-7299 are services, below.
            3500..=3999 | 7000..=7209 => Category::Hotels,
            4900..=4999 => Category::Utilities,
            5000..=5599 | 5700..=5999 => Category::Retail,
            5600..=5699 => Category::Clothing,
            6000..=6999 => Category::Financial,
            7800..=7999 => Category::Entertainment,
            8000..=8099 => Category::Health,
            8200..=8299 => Category::Education,
            // 7300-7399: business services; 8111 legal services is the only code of 8100-8199.
            7300..=7399 | 8100..=8199 | 8300..=8999 => Category::ProfessionalServices,
            9000..=9999 => Category::Government,
            _ => Category::Unknown,
        }
    }
}

impl fmt::Display for Mcc {
    /// The code as four digits (`0742`, `5411`), the way the standard writes it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}", self.0)
    }
}

impl fmt::Debug for Mcc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Mcc({})", self.0)
    }
}

impl From<u16> for Mcc {
    fn from(code: u16) -> Self {
        Self(code)
    }
}

impl From<Mcc> for u16 {
    fn from(mcc: Mcc) -> Self {
        mcc.0
    }
}

/// A group of merchant category codes, as [`Mcc::category`] returns it.
///
/// The groups are meant for spending reports: groceries apart from other shops, fuel
/// apart from other transport. More groups may be added in a minor release, so a `match`
/// needs a wildcard arm. The codes of each group are in the table of [`Mcc::category`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Category {
    /// The code is in none of the groups.
    Unknown,
    /// Agricultural services.
    Agriculture,
    /// Contractors and other contracted services: laundry and cleaning, barbers and beauty
    /// shops, funerals, repair shops.
    ContractedServices,
    /// Airlines, car rental, parking and car services, and local and long-distance
    /// transport.
    Transport,
    /// Fuel and service stations.
    Fuel,
    /// Utilities: electricity, gas, water.
    Utilities,
    /// Shops that are not groceries, clothing or fuel.
    Retail,
    /// Grocery stores, supermarkets, bakeries, markets.
    Groceries,
    /// Clothing and accessories.
    Clothing,
    /// Entertainment, sports and recreation.
    Entertainment,
    /// Restaurants, cafes, bars and fast food.
    Restaurants,
    /// Hotels and other lodging.
    Hotels,
    /// Doctors, hospitals, pharmacies, opticians.
    Health,
    /// Schools and education.
    Education,
    /// Professional, business and membership services: legal, accounting, advertising,
    /// computer services, consulting, associations.
    ProfessionalServices,
    /// Banks and other financial institutions.
    Financial,
    /// Money transfers.
    MoneyTransfer,
    /// Government services and fees.
    Government,
    /// Telecommunication: phone and internet.
    Telecom,
    /// Charities and donations.
    Charity,
}

impl Category {
    /// The name of the group as text: `"Groceries"`, `"ProfessionalServices"`.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_types::Category;
    ///
    /// assert_eq!(Category::Groceries.as_str(), "Groceries");
    /// assert_eq!(Category::MoneyTransfer.to_string(), "MoneyTransfer");
    /// ```
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::Agriculture => "Agriculture",
            Self::ContractedServices => "ContractedServices",
            Self::Transport => "Transport",
            Self::Fuel => "Fuel",
            Self::Utilities => "Utilities",
            Self::Retail => "Retail",
            Self::Groceries => "Groceries",
            Self::Clothing => "Clothing",
            Self::Entertainment => "Entertainment",
            Self::Restaurants => "Restaurants",
            Self::Hotels => "Hotels",
            Self::Health => "Health",
            Self::Education => "Education",
            Self::ProfessionalServices => "ProfessionalServices",
            Self::Financial => "Financial",
            Self::MoneyTransfer => "MoneyTransfer",
            Self::Government => "Government",
            Self::Telecom => "Telecom",
            Self::Charity => "Charity",
        }
    }
}

impl fmt::Display for Category {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn category(code: u16) -> Category {
        Mcc::new(code).category()
    }

    /// The cases of the Go SDK's `TestCode_Category` that still hold, with the values
    /// that were `int` there and are `u16` here (`-1` has no `u16`: see
    /// `above_every_range`). The blocks that differ from Go have tests of their own below.
    #[test]
    fn ranges_and_overrides_as_in_the_go_sdk() {
        use Category::*;
        let cases = [
            // Single codes inside or beside a range.
            (4829, MoneyTransfer),
            (4812, Telecom),
            (4813, Telecom),
            (4814, Telecom),
            (4816, Telecom),
            (4821, Telecom),
            (4899, Telecom),
            (5411, Groceries),
            (5422, Groceries),
            (5441, Groceries),
            (5451, Groceries),
            (5462, Groceries),
            (5499, Groceries),
            (5541, Fuel),
            (5542, Fuel),
            (5552, Fuel),
            (5983, Fuel),
            (5811, Restaurants),
            (5812, Restaurants),
            (5813, Restaurants),
            (5814, Restaurants),
            (8398, Charity),
            // Ranges and their edges.
            (1, Agriculture),
            (750, Agriculture),
            (1499, Agriculture),
            (1500, ContractedServices),
            (2000, ContractedServices),
            (2999, ContractedServices),
            (3000, Transport),
            (3299, Transport),
            (3300, Transport),
            (3499, Transport),
            (3500, Hotels),
            (3700, Hotels),
            (3999, Hotels),
            (4000, Transport),
            (4111, Transport),
            (4799, Transport),
            (4900, Utilities),
            (4950, Utilities),
            (4999, Utilities),
            (5000, Retail),
            (5300, Retail),
            (5599, Retail),
            (5600, Clothing),
            (5650, Clothing),
            (5699, Clothing),
            (5700, Retail),
            (5900, Retail),
            (5999, Retail),
            (6000, Financial),
            (6500, Financial),
            (6999, Financial),
            (7000, Hotels),
            (7100, Hotels),
            (7209, Hotels),
            (7800, Entertainment),
            (7900, Entertainment),
            (7999, Entertainment),
            (8000, Health),
            (8011, Health),
            (8099, Health),
            (8200, Education),
            (8211, Education),
            (8299, Education),
            (8300, ProfessionalServices),
            (8500, ProfessionalServices),
            (8999, ProfessionalServices),
            (9000, Government),
            (9311, Government),
            (9999, Government),
            // Gaps between the groups, and outside them.
            (0, Unknown),
            (4800, Unknown),
            (4811, Unknown),
            (4815, Unknown),
            (4898, Unknown),
            (7400, Unknown),
            (7499, Unknown),
            (7700, Unknown),
            (7799, Unknown),
            (10000, Unknown),
        ];
        for (code, want) in cases {
            assert_eq!(category(code), want, "MCC {code}");
        }
    }

    #[test]
    fn single_codes_win_over_the_range_around_them() {
        assert_eq!(category(5411), Category::Groceries);
        assert_eq!(category(5410), Category::Retail);
        assert_eq!(category(5412), Category::Retail);
        assert_eq!(category(5541), Category::Fuel);
        assert_eq!(category(5540), Category::Retail);
        assert_eq!(category(8398), Category::Charity);
        assert_eq!(category(8399), Category::ProfessionalServices);
        assert_eq!(category(8397), Category::ProfessionalServices);
    }

    #[test]
    fn pharmacies_and_medical_codes_are_health() {
        for code in [
            5912, 5122, 5975, 5976, 8011, 8021, 8031, 8041, 8042, 8043, 8044, 8049, 8050, 8062,
            8071, 8099,
        ] {
            assert_eq!(category(code), Category::Health, "MCC {code}");
        }
        // Next to the pharmacy code, a shop is still a shop.
        assert_eq!(category(5911), Category::Retail);
        assert_eq!(category(5913), Category::Retail);
    }

    #[test]
    fn unassigned_codes_the_go_sdk_lists_as_health() {
        // 5295 is `Retail` here: the Go source comment says "kept Retail", though its
        // code returned Health. 5292 stays `Health` as in Go. Neither is an assigned
        // MCC; these asserts pin the choice (see the pull request).
        assert_eq!(category(5295), Category::Retail);
        assert_eq!(category(5292), Category::Health);
    }

    #[test]
    fn lodging_is_hotels_and_airlines_and_car_rental_are_transport() {
        for code in [3500, 3501, 3750, 3999] {
            assert_eq!(category(code), Category::Hotels, "MCC {code}");
        }
        for code in [3000, 3100, 3299, 3300, 3499] {
            assert_eq!(category(code), Category::Transport, "MCC {code}");
        }
    }

    // The blocks below were in a wrong group, or in none, in the Go SDK's ranges. Each
    // code is one that ISO 18245 lists (the lists of the card schemes agree): see the
    // pull request that changed them.

    #[test]
    fn personal_services_are_not_lodging() {
        // 7210-7299: laundry, dry cleaning, photo studios, barbers, funerals, tax
        // preparation, massage, spas.
        for code in [
            7210, 7211, 7216, 7217, 7221, 7230, 7251, 7261, 7273, 7276, 7277, 7278, 7296, 7297,
            7298, 7299,
        ] {
            assert_eq!(category(code), Category::ContractedServices, "MCC {code}");
        }
        // The lodging in 7000-7209 stays lodging.
        for code in [7000, 7011, 7012, 7032, 7033, 7209] {
            assert_eq!(category(code), Category::Hotels, "MCC {code}");
        }
    }

    #[test]
    fn business_services_are_professional_services() {
        // 7300-7399: advertising, credit reporting, copying, cleaning, employment
        // agencies, computer services, consulting, security, equipment rental.
        for code in [
            7311, 7321, 7332, 7333, 7338, 7339, 7342, 7349, 7361, 7372, 7375, 7379, 7392, 7393,
            7394, 7395, 7399,
        ] {
            assert_eq!(category(code), Category::ProfessionalServices, "MCC {code}");
        }
    }

    #[test]
    fn vehicle_rental_parking_and_car_services_are_transport() {
        // 7500-7599: truck stop, car, truck and motor home rental, parking, body shops,
        // tyres, paint, service shops, car washes, towing.
        for code in [
            7511, 7512, 7513, 7519, 7523, 7531, 7534, 7535, 7538, 7542, 7549,
        ] {
            assert_eq!(category(code), Category::Transport, "MCC {code}");
        }
    }

    #[test]
    fn repair_shops_are_contracted_services() {
        // 7600-7699: electronics, air conditioning, appliances, watches, furniture,
        // welding, other repairs.
        for code in [7622, 7623, 7629, 7631, 7641, 7692, 7699] {
            assert_eq!(category(code), Category::ContractedServices, "MCC {code}");
        }
    }

    #[test]
    fn legal_services_are_professional_services() {
        // 8100-8199 holds one assigned code, 8111.
        for code in [8100, 8111, 8199] {
            assert_eq!(category(code), Category::ProfessionalServices, "MCC {code}");
        }
    }

    #[test]
    fn the_new_blocks_end_where_their_neighbours_start() {
        use Category::*;
        let cases = [
            (7209, Hotels),
            (7210, ContractedServices),
            (7299, ContractedServices),
            (7300, ProfessionalServices),
            (7399, ProfessionalServices),
            // Unassigned in ISO 18245: still no group.
            (7400, Unknown),
            (7499, Unknown),
            (7500, Transport),
            (7599, Transport),
            (7600, ContractedServices),
            (7699, ContractedServices),
            (7700, Unknown),
            (7799, Unknown),
            (7800, Entertainment),
            (8099, Health),
            (8100, ProfessionalServices),
            (8199, ProfessionalServices),
            (8200, Education),
        ];
        for (code, want) in cases {
            assert_eq!(category(code), want, "MCC {code}");
        }
    }

    #[test]
    fn above_every_range() {
        assert_eq!(category(10_000), Category::Unknown);
        assert_eq!(category(u16::MAX), Category::Unknown);
    }

    #[test]
    fn display_pads_to_four_digits() {
        assert_eq!(Mcc::new(5411).to_string(), "5411");
        assert_eq!(Mcc::new(742).to_string(), "0742");
        assert_eq!(Mcc::new(0).to_string(), "0000");
        assert_eq!(Mcc::new(12345).to_string(), "12345");
        assert_eq!(format!("{:?}", Mcc::new(742)), "Mcc(742)");
    }

    #[test]
    fn conversions() {
        assert_eq!(Mcc::from(5411), Mcc::new(5411));
        assert_eq!(u16::from(Mcc::new(5411)), 5411);
        assert_eq!(Mcc::new(5411).code(), 5411);
    }

    #[test]
    fn category_names() {
        assert_eq!(Category::Unknown.to_string(), "Unknown");
        assert_eq!(Category::ContractedServices.as_str(), "ContractedServices");
        assert_eq!(format!("{:>7}|", Category::Fuel), "   Fuel|");
    }

    proptest! {
        /// A code is `Unknown` exactly when it is outside every listed range: the
        /// independent check is the list of gaps.
        #[test]
        fn unknown_exactly_in_the_gaps(code in any::<u16>()) {
            let carved_out = [4812, 4813, 4814, 4816, 4821, 4829, 4899];
            let in_gap = code == 0
                || ((4800..=4899).contains(&code) && !carved_out.contains(&code))
                || (7400..=7499).contains(&code)
                || (7700..=7799).contains(&code)
                || code >= 10_000;
            prop_assert_eq!(category(code) == Category::Unknown, in_gap);
        }

        #[test]
        fn ranges_hold_across_their_whole_span(offset in 0_u16..500) {
            prop_assert_eq!(category(3500 + offset), Category::Hotels);
            prop_assert_eq!(category(3000 + offset), Category::Transport);
            prop_assert_eq!(category(8000 + offset % 100), Category::Health);
            prop_assert_eq!(category(7210 + offset % 90), Category::ContractedServices);
            prop_assert_eq!(category(7300 + offset % 100), Category::ProfessionalServices);
            prop_assert_eq!(category(7500 + offset % 100), Category::Transport);
            prop_assert_eq!(category(7600 + offset % 100), Category::ContractedServices);
        }
    }
}
