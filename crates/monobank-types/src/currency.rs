//! ISO 4217 currencies.

use core::fmt;
use core::str::FromStr;

/// A currency, identified by its ISO 4217 numeric code (`980` for the hryvnia).
///
/// This is how the bank names currencies: `currencyCode`, `currencyCodeA` and
/// `currencyCodeB` are numbers (`980`, `840`, `978`), and corp-api sends either the number
/// or the alpha-3 name (`"UAH"`). `Currency` wraps the number, so a currency cannot be
/// mixed up with an amount or an MCC, and knows the alpha-3 name and the number of
/// decimals of the codes in the ISO table.
///
/// A code is a number from 1 to 999: ISO 4217 gives it three digits, and `000` is none of
/// them. The rule is the same in [`Currency::new`], in text and in JSON, so there is no
/// `Currency` outside the range to read or to send.
///
/// A code in the range that is not in the table is still a valid `Currency`: the bank may
/// send a code this version of the SDK has never heard of, and decoding must not fail
/// because of it. Such a code has no alpha-3 name ([`alpha3`](Self::alpha3) is `None`),
/// prints as its number and has [2 decimals](Self::decimals).
///
/// The table is ISO 4217 "list one" (the current list of the maintenance agency, SIX,
/// published 2026-09-17) plus the codes withdrawn since 2017-01: every code in it is an
/// associated constant named after its alpha-3 code, such as [`Currency::UAH`],
/// [`Currency::USD`] or [`Currency::EUR`].
///
/// # Withdrawn codes and stability
///
/// A statement or a record from years ago can carry a code that ISO has since withdrawn,
/// so the constants follow these rules:
///
/// - A constant is never removed in a minor release, only in a major one.
/// - When ISO withdraws a code, its row and its constant stay, and the constant becomes
///   `#[deprecated]` ("withdrawn from ISO 4217 on 2026-01; kept so old statements still
///   decode; may be removed in a major release"). [`alpha3`](Self::alpha3),
///   [`decimals`](Self::decimals) and the parsing of the text keep working for it. The
///   compiler warns where the constant is used, so new code moves to the replacement
///   (`BGN` to `EUR`, `HRK` to `EUR`).
/// - New codes that ISO adds arrive in a minor release.
/// - If ISO changes the minor units of a currency, [`decimals`](Self::decimals) changes
///   with it, and the release notes (CHANGELOG) say so, because it changes how
///   [`Money`](crate::Money) prints and parses.
///
/// The table has the codes withdrawn since 2017-01, the year monobank started: `BYR`,
/// `MRO`, `STD`, `VEF`, `CUC`, `HRK`, `SLL`, `ZWL` and `BGN`. SIX's list of withdrawn
/// codes gives no minor units, so theirs are those of the last ISO list that had them
/// (`BYR` 0, the others 2). `ANG` (withdrawn 2025-03) is only a deprecated constant for
/// the same number as [`Currency::XCG`]: ISO gave the code 532 to the Caribbean guilder,
/// which replaced the Netherlands Antillean guilder 1:1, so `532` is `XCG` now, and the text
/// `"ANG"` reads as 532, which prints as `XCG`.
///
/// ```
/// use monobank_types::Currency;
///
/// // An old statement with the Bulgarian lev (975) still reads, with its name.
/// let lev: Currency = "975".parse()?;
/// assert_eq!(lev.alpha3(), Some("BGN"));
/// assert_eq!(lev.decimals(), 2);
/// assert_eq!("BGN".parse::<Currency>(), Ok(lev));
/// # Ok::<(), monobank_types::ParseCurrencyError>(())
/// ```
///
/// Naming the constant of a withdrawn code is a compiler warning:
///
/// ```compile_fail
/// #![deny(deprecated)]
/// use monobank_types::Currency;
///
/// let lev = Currency::BGN; // withdrawn from ISO 4217 on 2026-01
/// ```
///
/// # Examples
///
/// ```
/// use monobank_types::Currency;
///
/// // From the bank's number.
/// assert_eq!(Currency::new(980), Some(Currency::UAH));
/// assert_eq!(Currency::UAH.alpha3(), Some("UAH"));
/// assert_eq!(Currency::UAH.to_string(), "UAH");
///
/// // From text: the alpha-3 name or the number, as corp-api sends either.
/// assert_eq!("USD".parse::<Currency>(), Ok(Currency::USD));
/// assert_eq!("978".parse::<Currency>(), Ok(Currency::EUR));
///
/// // Decimals tell how many digits follow the point in major units.
/// assert_eq!(Currency::UAH.decimals(), 2);
/// assert_eq!(Currency::JPY.decimals(), 0);
/// assert_eq!(Currency::BHD.decimals(), 3);
///
/// // A code the table does not know still works.
/// let odd = Currency::try_from(777)?;
/// assert_eq!(odd.alpha3(), None);
/// assert_eq!(odd.to_string(), "777");
/// assert_eq!(odd.decimals(), 2);
///
/// // A number that cannot be a code does not.
/// assert_eq!(Currency::new(0), None);
/// assert_eq!(Currency::new(1000), None);
/// assert!("7777".parse::<Currency>().is_err());
/// # Ok::<(), monobank_types::CurrencyCodeError>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[doc(alias = "currencyCode")]
#[doc(alias = "currencyCodeA")]
#[doc(alias = "currencyCodeB")]
#[doc(alias = "ccy")]
pub struct Currency(u16);

impl Currency {
    /// The largest numeric code: ISO 4217 gives a code three digits.
    const MAX_NUMERIC: u16 = 999;

    /// Wraps an ISO 4217 numeric code, a number from 1 to 999, known to the table or not.
    /// `None` for 0 and for anything above 999, which cannot be a code.
    ///
    /// `Currency::try_from` does the same with an error in place of `None`. For a currency
    /// you know in advance use its constant, such as [`Currency::UAH`].
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_types::Currency;
    ///
    /// assert_eq!(Currency::new(980), Some(Currency::UAH));
    /// assert_eq!(Currency::new(0), None);
    /// assert_eq!(Currency::new(1000), None);
    ///
    /// // It is `const`, so a code of your own is checked when it compiles.
    /// const POINTS: Currency = match Currency::new(777) {
    ///     Some(currency) => currency,
    ///     None => panic!("not a currency code"),
    /// };
    /// assert_eq!(POINTS.numeric(), 777);
    /// ```
    #[must_use]
    pub const fn new(numeric: u16) -> Option<Self> {
        if numeric >= 1 && numeric <= Self::MAX_NUMERIC {
            Some(Self(numeric))
        } else {
            None
        }
    }

    /// The ISO 4217 numeric code, from 1 to 999: `980` for [`Currency::UAH`].
    #[must_use]
    pub const fn numeric(self) -> u16 {
        self.0
    }

    /// The alpha-3 code (`"UAH"`), or `None` for a code that is not in the ISO table.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_types::Currency;
    ///
    /// assert_eq!(Currency::USD.alpha3(), Some("USD"));
    /// assert_eq!("777".parse::<Currency>()?.alpha3(), None);
    /// # Ok::<(), monobank_types::ParseCurrencyError>(())
    /// ```
    #[must_use]
    pub fn alpha3(self) -> Option<&'static str> {
        self.entry().map(|entry| entry.alpha3)
    }

    /// How many digits follow the decimal point in the currency's major unit (ISO 4217
    /// "minor units"): 2 for the hryvnia and the dollar, 0 for the yen, 3 for the Bahraini
    /// dinar, 4 for the Unidad de Fomento ([`Currency::CLF`]).
    ///
    /// A code that is not in the table has 2 decimals, and so do the table's codes
    /// that ISO gives no minor unit ("N.A." for precious metals, the SDR, the test code
    /// `XTS` and `XXX`).
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_types::Currency;
    ///
    /// assert_eq!(Currency::UAH.decimals(), 2);
    /// assert_eq!(Currency::JPY.decimals(), 0);
    /// assert_eq!(Currency::BHD.decimals(), 3);
    /// assert_eq!(Currency::CLF.decimals(), 4);
    /// assert_eq!("777".parse::<Currency>()?.decimals(), 2); // not in the table
    /// # Ok::<(), monobank_types::ParseCurrencyError>(())
    /// ```
    #[must_use]
    pub fn decimals(self) -> u8 {
        self.entry()
            .map_or(DEFAULT_DECIMALS, |entry| entry.decimals)
    }

    /// The sign people write for the currency in a price (`"₴"` for the hryvnia), or `None`
    /// when this version of the SDK has no symbol for it.
    ///
    /// Only the common currencies have one: the hryvnia `₴`, the dollar `$`, the euro `€`,
    /// the pound `£`, the zloty `zł`, the Swiss franc `CHF`, the yen `¥` and the Czech
    /// koruna `Kč`. Every other code, in the ISO table or not, gives `None`: write its
    /// [`alpha3`](Self::alpha3) code, which is never ambiguous.
    ///
    /// A symbol can be shared (`$` is also the Canadian and Australian dollar, `¥` the
    /// yuan), so `$` here means the US dollar only, `¥` the yen only, and the yuan has
    /// none. This is why [`Money`](crate::Money)'s `Display` is not changed: it writes the
    /// number and the alpha-3 code (`125.50 UAH`), which says which currency it is. Use the
    /// symbol where a person reads one currency (a price list in hryvnias), not where
    /// amounts of several currencies meet.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_types::{Currency, Money};
    ///
    /// assert_eq!(Currency::UAH.symbol(), Some("₴"));
    /// assert_eq!(Currency::USD.symbol(), Some("$"));
    /// assert_eq!(Currency::BHD.symbol(), None); // write "BHD"
    ///
    /// // `Display` is "125.50 UAH": the number, a space, the code. To show `₴ 125.50`,
    /// // swap the code for the symbol when there is one.
    /// let price = Money::new(12550, Currency::UAH);
    /// assert_eq!(price.to_string(), "125.50 UAH");
    /// let text = price.to_string();
    /// let number = text.split_once(' ').map_or(text.as_str(), |(number, _)| number);
    /// let shown = match price.currency().symbol() {
    ///     Some(sign) => format!("{sign} {number}"),
    ///     None => text.clone(),
    /// };
    /// assert_eq!(shown, "₴ 125.50");
    /// ```
    #[must_use]
    pub const fn symbol(self) -> Option<&'static str> {
        match self {
            Self::UAH => Some("₴"),
            Self::USD => Some("$"),
            Self::EUR => Some("€"),
            Self::GBP => Some("£"),
            Self::PLN => Some("zł"),
            Self::CHF => Some("CHF"),
            Self::JPY => Some("¥"),
            Self::CZK => Some("Kč"),
            _ => None,
        }
    }

    /// Finds a currency by its alpha-3 code (`"UAH"`), `None` if the table has no such
    /// code. The match is exact: `"uah"` is not a currency, as ISO writes the codes in
    /// capitals.
    ///
    /// To accept a number as well, use [`FromStr`] (`"980".parse()`).
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_types::Currency;
    ///
    /// assert_eq!(Currency::from_alpha3("EUR"), Some(Currency::EUR));
    /// assert_eq!(Currency::from_alpha3("eur"), None);
    /// assert_eq!(Currency::from_alpha3("980"), None);
    /// ```
    #[must_use]
    pub fn from_alpha3(alpha3: &str) -> Option<Self> {
        // The one withdrawn code without a row of its own: ISO gave its number to `XCG`.
        let alpha3 = if alpha3 == "ANG" { "XCG" } else { alpha3 };
        // A scan of about 180 three-letter strings: the lookup is rare (text from the
        // bank, user input), so a second, alpha-sorted table is not worth keeping in sync.
        TABLE
            .iter()
            .find(|entry| entry.alpha3 == alpha3)
            .map(|entry| Self(entry.numeric))
    }

    /// The table row of this code, found by binary search over the numeric codes.
    fn entry(self) -> Option<&'static Entry> {
        TABLE
            .binary_search_by_key(&self.0, |entry| entry.numeric)
            .ok()
            .and_then(|index| TABLE.get(index))
    }
}

// Notes on the data above and below:
// - Do not add `Currency::ALL`: it is the code of the Albanian lek.
// - Rows are sorted by numeric code (a test checks it): `entry` binary-searches them.
// - A row with a fifth element is a code ISO has withdrawn: its constant is
//   `#[deprecated]` with that text and the row stays (see "Withdrawn codes" in the docs
//   of `Currency`). The note is a literal because `deprecated` takes no `concat!`.
macro_rules! currencies {
    ($(($alpha:ident, $numeric:literal, $decimals:literal, $name:literal $(, $withdrawn:literal)?)),* $(,)?) => {
        // One constant per code, named after its alpha-3 code.
        impl Currency {
            $(
                #[doc = concat!(
                    $name, ": `", stringify!($alpha), "`, code ", stringify!($numeric),
                    ", ", stringify!($decimals), " decimals."
                )]
                $(#[deprecated(note = $withdrawn)])?
                pub const $alpha: Currency = Currency($numeric);
            )*
        }

        // ISO 4217 list one (SIX, published 2026-09-17) plus the codes withdrawn since
        // 2017-01 (list three, published 2026-01-01), one row per currency code, sorted by
        // numeric code. Countries that share a currency are one row.
        const TABLE: &[Entry] = &[
            $(Entry { numeric: $numeric, alpha3: stringify!($alpha), decimals: $decimals }),*
        ];
    };
}

currencies! {
    (ALL, 8, 2, "Lek"),
    (DZD, 12, 2, "Algerian Dinar"),
    (ARS, 32, 2, "Argentine Peso"),
    (AUD, 36, 2, "Australian Dollar"),
    (BSD, 44, 2, "Bahamian Dollar"),
    (BHD, 48, 3, "Bahraini Dinar"),
    (BDT, 50, 2, "Taka"),
    (AMD, 51, 2, "Armenian Dram"),
    (BBD, 52, 2, "Barbados Dollar"),
    (BMD, 60, 2, "Bermudian Dollar"),
    (BTN, 64, 2, "Ngultrum"),
    (BOB, 68, 2, "Boliviano"),
    (BWP, 72, 2, "Pula"),
    (BZD, 84, 2, "Belize Dollar"),
    (SBD, 90, 2, "Solomon Islands Dollar"),
    (BND, 96, 2, "Brunei Dollar"),
    (MMK, 104, 2, "Kyat"),
    (BIF, 108, 0, "Burundi Franc"),
    (KHR, 116, 2, "Riel"),
    (CAD, 124, 2, "Canadian Dollar"),
    (CVE, 132, 2, "Cabo Verde Escudo"),
    (KYD, 136, 2, "Cayman Islands Dollar"),
    (LKR, 144, 2, "Sri Lanka Rupee"),
    (CLP, 152, 0, "Chilean Peso"),
    (CNY, 156, 2, "Yuan Renminbi"),
    (COP, 170, 2, "Colombian Peso"),
    (KMF, 174, 0, "Comorian Franc"),
    (CRC, 188, 2, "Costa Rican Colon"),
    (HRK, 191, 2, "Croatian Kuna", "withdrawn from ISO 4217 on 2023-01; kept so old statements still decode; may be removed in a major release"),
    (CUP, 192, 2, "Cuban Peso"),
    (CZK, 203, 2, "Czech Koruna"),
    (DKK, 208, 2, "Danish Krone"),
    (DOP, 214, 2, "Dominican Peso"),
    (SVC, 222, 2, "El Salvador Colon"),
    (ETB, 230, 2, "Ethiopian Birr"),
    (ERN, 232, 2, "Nakfa"),
    (FKP, 238, 2, "Falkland Islands Pound"),
    (FJD, 242, 2, "Fiji Dollar"),
    (DJF, 262, 0, "Djibouti Franc"),
    (GMD, 270, 2, "Dalasi"),
    (GIP, 292, 2, "Gibraltar Pound"),
    (GTQ, 320, 2, "Quetzal"),
    (GNF, 324, 0, "Guinean Franc"),
    (GYD, 328, 2, "Guyana Dollar"),
    (HTG, 332, 2, "Gourde"),
    (HNL, 340, 2, "Lempira"),
    (HKD, 344, 2, "Hong Kong Dollar"),
    (HUF, 348, 2, "Forint"),
    (ISK, 352, 0, "Iceland Krona"),
    (INR, 356, 2, "Indian Rupee"),
    (IDR, 360, 2, "Rupiah"),
    (IRR, 364, 2, "Iranian Rial"),
    (IQD, 368, 3, "Iraqi Dinar"),
    (ILS, 376, 2, "New Israeli Sheqel"),
    (JMD, 388, 2, "Jamaican Dollar"),
    (JPY, 392, 0, "Yen"),
    (XAD, 396, 2, "Arab Accounting Dinar"),
    (KZT, 398, 2, "Tenge"),
    (JOD, 400, 3, "Jordanian Dinar"),
    (KES, 404, 2, "Kenyan Shilling"),
    (KPW, 408, 2, "North Korean Won"),
    (KRW, 410, 0, "Won"),
    (KWD, 414, 3, "Kuwaiti Dinar"),
    (KGS, 417, 2, "Som"),
    (LAK, 418, 2, "Lao Kip"),
    (LBP, 422, 2, "Lebanese Pound"),
    (LSL, 426, 2, "Loti"),
    (LRD, 430, 2, "Liberian Dollar"),
    (LYD, 434, 3, "Libyan Dinar"),
    (MOP, 446, 2, "Pataca"),
    (MWK, 454, 2, "Malawi Kwacha"),
    (MYR, 458, 2, "Malaysian Ringgit"),
    (MVR, 462, 2, "Rufiyaa"),
    (MRO, 478, 2, "Ouguiya", "withdrawn from ISO 4217 on 2017-12; kept so old statements still decode; may be removed in a major release"),
    (MUR, 480, 2, "Mauritius Rupee"),
    (MXN, 484, 2, "Mexican Peso"),
    (MNT, 496, 2, "Tugrik"),
    (MDL, 498, 2, "Moldovan Leu"),
    (MAD, 504, 2, "Moroccan Dirham"),
    (OMR, 512, 3, "Rial Omani"),
    (NAD, 516, 2, "Namibia Dollar"),
    (NPR, 524, 2, "Nepalese Rupee"),
    (XCG, 532, 2, "Caribbean Guilder"),
    (AWG, 533, 2, "Aruban Florin"),
    (VUV, 548, 0, "Vatu"),
    (NZD, 554, 2, "New Zealand Dollar"),
    (NIO, 558, 2, "Cordoba Oro"),
    (NGN, 566, 2, "Naira"),
    (NOK, 578, 2, "Norwegian Krone"),
    (PKR, 586, 2, "Pakistan Rupee"),
    (PAB, 590, 2, "Balboa"),
    (PGK, 598, 2, "Kina"),
    (PYG, 600, 0, "Guarani"),
    (PEN, 604, 2, "Sol"),
    (PHP, 608, 2, "Philippine Peso"),
    (QAR, 634, 2, "Qatari Rial"),
    (RUB, 643, 2, "Russian Ruble"),
    (RWF, 646, 0, "Rwanda Franc"),
    (SHP, 654, 2, "Saint Helena Pound"),
    (STD, 678, 2, "Dobra", "withdrawn from ISO 4217 on 2017-12; kept so old statements still decode; may be removed in a major release"),
    (SAR, 682, 2, "Saudi Riyal"),
    (SCR, 690, 2, "Seychelles Rupee"),
    (SLL, 694, 2, "Leone", "withdrawn from ISO 4217 on 2023-12; kept so old statements still decode; may be removed in a major release"),
    (SGD, 702, 2, "Singapore Dollar"),
    (VND, 704, 0, "Dong"),
    (SOS, 706, 2, "Somali Shilling"),
    (ZAR, 710, 2, "Rand"),
    (SSP, 728, 2, "South Sudanese Pound"),
    (SZL, 748, 2, "Lilangeni"),
    (SEK, 752, 2, "Swedish Krona"),
    (CHF, 756, 2, "Swiss Franc"),
    (SYP, 760, 2, "Syrian Pound"),
    (THB, 764, 2, "Baht"),
    (TOP, 776, 2, "Pa'anga"),
    (TTD, 780, 2, "Trinidad and Tobago Dollar"),
    (AED, 784, 2, "UAE Dirham"),
    (TND, 788, 3, "Tunisian Dinar"),
    (UGX, 800, 0, "Uganda Shilling"),
    (MKD, 807, 2, "Denar"),
    (EGP, 818, 2, "Egyptian Pound"),
    (GBP, 826, 2, "Pound Sterling"),
    (TZS, 834, 2, "Tanzanian Shilling"),
    (USD, 840, 2, "US Dollar"),
    (UYU, 858, 2, "Peso Uruguayo"),
    (UZS, 860, 2, "Uzbekistan Sum"),
    (WST, 882, 2, "Tala"),
    (YER, 886, 2, "Yemeni Rial"),
    (TWD, 901, 2, "New Taiwan Dollar"),
    (ZWG, 924, 2, "Zimbabwe Gold"),
    (SLE, 925, 2, "Leone"),
    (VED, 926, 2, "Bolívar Soberano"),
    (UYW, 927, 4, "Unidad Previsional"),
    (VES, 928, 2, "Bolívar Soberano"),
    (MRU, 929, 2, "Ouguiya"),
    (STN, 930, 2, "Dobra"),
    (CUC, 931, 2, "Peso Convertible", "withdrawn from ISO 4217 on 2021-06; kept so old statements still decode; may be removed in a major release"),
    (ZWL, 932, 2, "Zimbabwe Dollar", "withdrawn from ISO 4217 on 2024-09; kept so old statements still decode; may be removed in a major release"),
    (BYN, 933, 2, "Belarusian Ruble"),
    (TMT, 934, 2, "Turkmenistan New Manat"),
    (GHS, 936, 2, "Ghana Cedi"),
    (VEF, 937, 2, "Bolivar Fuerte", "withdrawn from ISO 4217 on 2018-08; kept so old statements still decode; may be removed in a major release"),
    (SDG, 938, 2, "Sudanese Pound"),
    (UYI, 940, 0, "Uruguay Peso en Unidades Indexadas (UI)"),
    (RSD, 941, 2, "Serbian Dinar"),
    (MZN, 943, 2, "Mozambique Metical"),
    (AZN, 944, 2, "Azerbaijan Manat"),
    (RON, 946, 2, "Romanian Leu"),
    (CHE, 947, 2, "WIR Euro"),
    (CHW, 948, 2, "WIR Franc"),
    (TRY, 949, 2, "Turkish Lira"),
    (XAF, 950, 0, "CFA Franc BEAC"),
    (XCD, 951, 2, "East Caribbean Dollar"),
    (XOF, 952, 0, "CFA Franc BCEAO"),
    (XPF, 953, 0, "CFP Franc"),
    (XBA, 955, 2, "Bond Markets Unit European Composite Unit (EURCO); ISO 4217 gives no minor unit, 2 is used"),
    (XBB, 956, 2, "Bond Markets Unit European Monetary Unit (E.M.U.-6); ISO 4217 gives no minor unit, 2 is used"),
    (XBC, 957, 2, "Bond Markets Unit European Unit of Account 9 (E.U.A.-9); ISO 4217 gives no minor unit, 2 is used"),
    (XBD, 958, 2, "Bond Markets Unit European Unit of Account 17 (E.U.A.-17); ISO 4217 gives no minor unit, 2 is used"),
    (XAU, 959, 2, "Gold; ISO 4217 gives no minor unit, 2 is used"),
    (XDR, 960, 2, "SDR (Special Drawing Right); ISO 4217 gives no minor unit, 2 is used"),
    (XAG, 961, 2, "Silver; ISO 4217 gives no minor unit, 2 is used"),
    (XPT, 962, 2, "Platinum; ISO 4217 gives no minor unit, 2 is used"),
    (XTS, 963, 2, "Codes specifically reserved for testing purposes; ISO 4217 gives no minor unit, 2 is used"),
    (XPD, 964, 2, "Palladium; ISO 4217 gives no minor unit, 2 is used"),
    (XUA, 965, 2, "ADB Unit of Account; ISO 4217 gives no minor unit, 2 is used"),
    (ZMW, 967, 2, "Zambian Kwacha"),
    (SRD, 968, 2, "Surinam Dollar"),
    (MGA, 969, 2, "Malagasy Ariary"),
    (COU, 970, 2, "Unidad de Valor Real"),
    (AFN, 971, 2, "Afghani"),
    (TJS, 972, 2, "Somoni"),
    (AOA, 973, 2, "Kwanza"),
    (BYR, 974, 0, "Belarusian Ruble", "withdrawn from ISO 4217 on 2017-01; kept so old statements still decode; may be removed in a major release"),
    (BGN, 975, 2, "Bulgarian Lev", "withdrawn from ISO 4217 on 2026-01; kept so old statements still decode; may be removed in a major release"),
    (CDF, 976, 2, "Congolese Franc"),
    (BAM, 977, 2, "Convertible Mark"),
    (EUR, 978, 2, "Euro"),
    (MXV, 979, 2, "Mexican Unidad de Inversion (UDI)"),
    (UAH, 980, 2, "Hryvnia"),
    (GEL, 981, 2, "Lari"),
    (BOV, 984, 2, "Mvdol"),
    (PLN, 985, 2, "Zloty"),
    (BRL, 986, 2, "Brazilian Real"),
    (CLF, 990, 4, "Unidad de Fomento"),
    (XSU, 994, 2, "Sucre; ISO 4217 gives no minor unit, 2 is used"),
    (USN, 997, 2, "US Dollar (Next day)"),
    (XXX, 999, 2, "The codes assigned for transactions where no currency is involved; ISO 4217 gives no minor unit, 2 is used"),
}

impl Currency {
    /// The Netherlands Antillean guilder: `ANG`, code 532, 2 decimals. ISO gave the number
    /// 532 to the Caribbean guilder ([`Currency::XCG`]) when it replaced the Antillean
    /// guilder, so this is the same `Currency` as `XCG`, kept so code that names `ANG`
    /// still compiles.
    #[deprecated(
        note = "withdrawn from ISO 4217 on 2025-03; the code 532 is now XCG (Caribbean guilder), use Currency::XCG; kept so old code still compiles; may be removed in a major release"
    )]
    pub const ANG: Currency = Currency(532);
}

/// Decimals of a code that is not in the table.
const DEFAULT_DECIMALS: u8 = 2;

/// One row of [`TABLE`].
struct Entry {
    numeric: u16,
    alpha3: &'static str,
    decimals: u8,
}

impl fmt::Display for Currency {
    /// The alpha-3 code (`UAH`), or the number (`777`) for a code that is not in the
    /// table. [`FromStr`] reads both back.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.alpha3() {
            Some(alpha3) => f.pad(alpha3),
            None => fmt::Display::fmt(&self.0, f),
        }
    }
}

impl fmt::Debug for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.alpha3() {
            Some(alpha3) => write!(f, "Currency({} {alpha3})", self.0),
            None => write!(f, "Currency({})", self.0),
        }
    }
}

impl TryFrom<u16> for Currency {
    type Error = CurrencyCodeError;

    /// [`Currency::new`] with an error for a number that cannot be a code.
    fn try_from(numeric: u16) -> Result<Self, Self::Error> {
        Self::new(numeric).ok_or(CurrencyCodeError)
    }
}

impl From<Currency> for u16 {
    fn from(currency: Currency) -> Self {
        currency.0
    }
}

/// The number cannot be an ISO 4217 code: it is 0 or above 999.
///
/// Returned by `Currency::try_from` (`Currency::try_from(1000)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct CurrencyCodeError;

impl fmt::Display for CurrencyCodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not an ISO 4217 numeric code (a number from 1 to 999)")
    }
}

impl core::error::Error for CurrencyCodeError {}

/// The text is neither an alpha-3 code from the ISO table nor a number from 1 to 999.
///
/// Returned by `Currency::from_str` (`"abc".parse::<Currency>()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ParseCurrencyError;

impl fmt::Display for ParseCurrencyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not an ISO 4217 alpha-3 code (\"UAH\") or numeric code (\"980\")")
    }
}

impl core::error::Error for ParseCurrencyError {}

impl FromStr for Currency {
    type Err = ParseCurrencyError;

    /// Reads an alpha-3 code (`"UAH"`) or a numeric code (`"980"`, `"036"`).
    ///
    /// corp-api sends the currency of a statement either way, so both are accepted. An
    /// alpha-3 code must be in the ISO table and written in capitals. A number must be
    /// only digits and from 1 to 999; it need not be in the table (see [`Currency`]).
    ///
    /// # Errors
    ///
    /// [`ParseCurrencyError`] for anything else: empty text, `"uah"`, `"XYZ"`, `"-980"`,
    /// `"98a"`, `"000"`, `"1000"`.
    ///
    /// # Examples
    ///
    /// ```
    /// use monobank_types::Currency;
    ///
    /// assert_eq!("UAH".parse::<Currency>(), Ok(Currency::UAH));
    /// assert_eq!("980".parse::<Currency>(), Ok(Currency::UAH));
    /// assert_eq!("036".parse::<Currency>(), Ok(Currency::AUD));
    /// assert_eq!("777".parse::<Currency>().map(Currency::numeric), Ok(777));
    ///
    /// assert!("000".parse::<Currency>().is_err());
    /// assert!("1000".parse::<Currency>().is_err());
    /// assert!("uah".parse::<Currency>().is_err());
    /// assert!("XYZ".parse::<Currency>().is_err());
    /// assert!("".parse::<Currency>().is_err());
    /// ```
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(currency) = Self::from_alpha3(s) {
            return Ok(currency);
        }
        // `u16::from_str` alone would also take a leading `+`.
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ParseCurrencyError);
        }
        s.parse().ok().and_then(Self::new).ok_or(ParseCurrencyError)
    }
}

/// Every currency of the table, for tests in this crate.
#[cfg(test)]
pub(crate) fn known() -> impl Iterator<Item = Currency> {
    TABLE.iter().map(|entry| Currency(entry.numeric))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// A code in the range that is not in the table.
    const UNLISTED: Currency = Currency(777);

    #[test]
    fn a_code_is_a_number_from_1_to_999() {
        for code in [1, 7, 36, 777, 980, 998, 999] {
            assert_eq!(Currency::new(code).map(Currency::numeric), Some(code));
            assert_eq!(Currency::try_from(code).map(Currency::numeric), Ok(code));
        }
        for code in [0, 1000, 1001, 7777, 9999, u16::MAX] {
            assert_eq!(Currency::new(code), None, "{code}");
            assert_eq!(Currency::try_from(code), Err(CurrencyCodeError), "{code}");
        }
        const FOUND: Option<Currency> = Currency::new(980);
        assert_eq!(FOUND, Some(Currency::UAH));
    }

    #[test]
    fn the_code_error_names_the_range() {
        assert_eq!(
            CurrencyCodeError.to_string(),
            "not an ISO 4217 numeric code (a number from 1 to 999)"
        );
    }

    #[test]
    fn decimals_of_the_main_currencies() {
        assert_eq!(Currency::UAH.decimals(), 2);
        assert_eq!(Currency::USD.decimals(), 2);
        assert_eq!(Currency::EUR.decimals(), 2);
        assert_eq!(Currency::JPY.decimals(), 0);
        assert_eq!(Currency::KRW.decimals(), 0);
        assert_eq!(Currency::BHD.decimals(), 3);
        assert_eq!(Currency::KWD.decimals(), 3);
        assert_eq!(Currency::CLF.decimals(), 4);
        assert_eq!(Currency::UYW.decimals(), 4);
    }

    #[test]
    fn the_common_currencies_have_a_symbol() {
        for (currency, symbol) in [
            (Currency::UAH, "₴"),
            (Currency::USD, "$"),
            (Currency::EUR, "€"),
            (Currency::GBP, "£"),
            (Currency::PLN, "zł"),
            (Currency::CHF, "CHF"),
            (Currency::JPY, "¥"),
            (Currency::CZK, "Kč"),
        ] {
            assert_eq!(currency.symbol(), Some(symbol), "{currency}");
        }
    }

    #[test]
    fn other_currencies_have_none_and_a_shared_sign_goes_to_one_currency() {
        // In the table, with no symbol here.
        for currency in [Currency::BHD, Currency::KZT, Currency::TRY, Currency::XAU] {
            assert_eq!(currency.symbol(), None, "{currency}");
        }
        // The yuan shares the yen's `¥` and the Canadian and Australian dollars share `$`:
        // only the yen and the US dollar have them, so a sign never names two currencies.
        for currency in [Currency::CNY, Currency::CAD, Currency::AUD] {
            assert_eq!(currency.symbol(), None, "{currency}");
        }
        // Not in the table.
        assert_eq!(UNLISTED.symbol(), None);
    }

    #[test]
    fn a_symbol_names_one_currency_and_does_not_change_the_text_of_money() {
        let signs: Vec<_> = (1..=999)
            .filter_map(|code| Currency(code).symbol())
            .collect();
        let mut unique = signs.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(signs.len(), unique.len(), "{signs:?}");

        assert_eq!(
            crate::Money::new(12550, Currency::UAH).to_string(),
            "125.50 UAH"
        );
    }

    #[test]
    fn decimals_of_an_unknown_code_is_two() {
        assert_eq!(UNLISTED.decimals(), 2);
        assert_eq!(Currency(1).decimals(), 2);
    }

    #[test]
    fn codes_without_a_minor_unit_in_iso_have_two_decimals() {
        for currency in [
            Currency::XAU,
            Currency::XAG,
            Currency::XPT,
            Currency::XPD,
            Currency::XDR,
            Currency::XTS,
            Currency::XXX,
        ] {
            assert_eq!(currency.decimals(), 2, "{currency}");
        }
    }

    #[test]
    fn constants_carry_the_iso_numbers() {
        let expected = [
            (Currency::UAH, 980),
            (Currency::USD, 840),
            (Currency::EUR, 978),
            (Currency::GBP, 826),
            (Currency::PLN, 985),
            (Currency::CHF, 756),
            (Currency::JPY, 392),
            (Currency::CZK, 203),
            (Currency::CAD, 124),
            (Currency::AUD, 36),
            (Currency::CNY, 156),
            (Currency::BHD, 48),
            (Currency::JOD, 400),
            (Currency::KWD, 414),
            (Currency::OMR, 512),
            (Currency::TND, 788),
            (Currency::KRW, 410),
            (Currency::RUB, 643),
            (Currency::BYN, 933),
            (Currency::TRY, 949),
        ];
        for (currency, numeric) in expected {
            assert_eq!(currency.numeric(), numeric, "{currency}");
        }
    }

    // The withdrawn codes stay (see "Withdrawn codes and stability"): this list is the
    // promise, so a change that drops one fails here and has to be a major release.
    #[test]
    #[allow(deprecated)]
    fn withdrawn_codes_keep_their_rows_and_constants() {
        let withdrawn = [
            (Currency::BYR, "BYR", 974, 0),
            (Currency::MRO, "MRO", 478, 2),
            (Currency::STD, "STD", 678, 2),
            (Currency::VEF, "VEF", 937, 2),
            (Currency::CUC, "CUC", 931, 2),
            (Currency::HRK, "HRK", 191, 2),
            (Currency::SLL, "SLL", 694, 2),
            (Currency::ZWL, "ZWL", 932, 2),
            (Currency::BGN, "BGN", 975, 2),
        ];
        for (currency, alpha3, numeric, decimals) in withdrawn {
            assert_eq!(currency.numeric(), numeric, "{alpha3}");
            assert_eq!(currency.alpha3(), Some(alpha3));
            assert_eq!(currency.decimals(), decimals, "{alpha3}");
            assert_eq!(Currency::from_alpha3(alpha3), Some(currency));
            assert_eq!(alpha3.parse::<Currency>(), Ok(currency));
            assert_eq!(numeric.to_string().parse::<Currency>(), Ok(currency));
            assert_eq!(currency.to_string(), alpha3);
        }
    }

    #[test]
    #[allow(deprecated)]
    fn a_withdrawn_code_whose_number_was_reused_is_the_new_currency() {
        // ISO gave 532 to the Caribbean guilder when it replaced the Antillean guilder.
        assert_eq!(Currency::ANG, Currency::XCG);
        assert_eq!(Currency::ANG.alpha3(), Some("XCG"));
        // 1:1, so an amount in the old one is the same amount in the new one.
        assert_eq!(Currency::from_alpha3("ANG"), Some(Currency::XCG));
        assert_eq!("ANG".parse::<Currency>(), Ok(Currency::XCG));
        assert_eq!(Currency::from_alpha3("ANG").unwrap().to_string(), "XCG");
        assert_eq!(Currency::from_alpha3("ang"), None);
        #[cfg(feature = "serde")]
        assert_eq!(
            serde_json::from_str::<Currency>(r#""ANG""#).unwrap(),
            Currency::XCG
        );
    }

    #[test]
    fn alpha3_of_known_and_unknown_codes() {
        assert_eq!(Currency::UAH.alpha3(), Some("UAH"));
        assert_eq!(Currency(840).alpha3(), Some("USD"));
        assert_eq!(UNLISTED.alpha3(), None);
    }

    #[test]
    fn display_is_alpha3_or_the_number() {
        assert_eq!(Currency::UAH.to_string(), "UAH");
        assert_eq!(UNLISTED.to_string(), "777");
        // `Display` honours width, like the std types do.
        assert_eq!(format!("{:>5}|", Currency::UAH), "  UAH|");
        assert_eq!(format!("{:<6}|", Currency(7)), "7     |");
    }

    #[test]
    fn debug_shows_the_number_and_the_name() {
        assert_eq!(format!("{:?}", Currency::UAH), "Currency(980 UAH)");
        assert_eq!(format!("{UNLISTED:?}"), "Currency(777)");
    }

    #[test]
    fn from_alpha3_is_exact() {
        assert_eq!(Currency::from_alpha3("UAH"), Some(Currency::UAH));
        assert_eq!(Currency::from_alpha3("USD"), Some(Currency::USD));
        assert_eq!(Currency::from_alpha3("XYZ"), None);
        assert_eq!(Currency::from_alpha3(""), None);
        assert_eq!(Currency::from_alpha3("uah"), None);
        assert_eq!(Currency::from_alpha3("UAH UAH"), None);
        assert_eq!(Currency::from_alpha3("UAH "), None);
        assert_eq!(Currency::from_alpha3("980"), None);
    }

    #[test]
    fn from_str_accepts_alpha3_and_numbers() {
        let cases = [
            ("UAH", Some(Currency::UAH)),
            ("USD", Some(Currency::USD)),
            ("980", Some(Currency::UAH)),
            ("840", Some(Currency::USD)),
            ("036", Some(Currency::AUD)),
            ("36", Some(Currency::AUD)),
            ("777", Some(UNLISTED)),
            ("1", Some(Currency(1))),
            ("001", Some(Currency(1))),
            ("999", Some(Currency::XXX)),
            ("0", None),
            ("000", None),
            ("1000", None),
            ("7777", None),
            ("65535", None),
            ("XYZ", None),
            ("", None),
            ("uah", None),
            ("-980", None),
            ("+980", None),
            ("980.0", None),
            ("1e2", None),
            (" 980", None),
            ("980 ", None),
            ("98a", None),
            ("65536", None),
            ("99999999999999999999", None),
            ("٩٨٠", None), // Arabic-Indic digits are not ASCII digits
        ];
        for (text, want) in cases {
            assert_eq!(text.parse::<Currency>().ok(), want, "{text:?}");
        }
    }

    #[test]
    fn parse_error_message_names_the_formats() {
        let message = "x".parse::<Currency>().err().map(|e| e.to_string());
        assert_eq!(
            message.as_deref(),
            Some("not an ISO 4217 alpha-3 code (\"UAH\") or numeric code (\"980\")")
        );
    }

    #[test]
    fn u16_conversions() {
        assert_eq!(Currency::try_from(980), Ok(Currency::UAH));
        assert_eq!(u16::from(Currency::UAH), 980);
    }

    #[test]
    fn table_is_sorted_by_numeric_code_and_has_no_duplicates() {
        assert!(
            TABLE
                .windows(2)
                .all(|pair| pair[0].numeric < pair[1].numeric)
        );
        for (i, a) in TABLE.iter().enumerate() {
            for b in TABLE.iter().skip(i + 1) {
                assert_ne!(a.alpha3, b.alpha3);
            }
        }
    }

    #[test]
    fn table_rows_are_well_formed() {
        for entry in TABLE {
            assert_eq!(entry.alpha3.len(), 3, "{}", entry.alpha3);
            assert!(entry.alpha3.bytes().all(|b| b.is_ascii_uppercase()));
            assert!((1..=999).contains(&entry.numeric), "{}", entry.alpha3);
            // `Money`'s `Display` computes 10^decimals in a u64.
            assert!(entry.decimals <= 4, "{}", entry.alpha3);
        }
    }

    #[test]
    fn every_code_of_the_table_round_trips() {
        assert!(TABLE.len() > 150);
        for currency in known() {
            let alpha3 = currency.alpha3().expect("known code has a name");
            assert_eq!(Currency::from_alpha3(alpha3), Some(currency));
            assert_eq!(alpha3.parse::<Currency>(), Ok(currency));
            assert_eq!(currency.to_string(), alpha3);
            assert_eq!(
                currency.numeric().to_string().parse::<Currency>(),
                Ok(currency)
            );
        }
    }

    proptest! {
        #[test]
        fn display_then_parse_gives_the_same_currency(code in 1_u16..=999) {
            let currency = Currency::new(code).expect("a code");
            prop_assert_eq!(currency.to_string().parse::<Currency>(), Ok(currency));
            prop_assert_eq!(code.to_string().parse::<Currency>(), Ok(currency));
            prop_assert_eq!(format!("{code:03}").parse::<Currency>(), Ok(currency));
        }

        #[test]
        fn every_way_to_a_currency_has_one_rule(code in any::<u16>()) {
            let valid = (1..=999).contains(&code);
            prop_assert_eq!(Currency::new(code).is_some(), valid);
            prop_assert_eq!(Currency::try_from(code).is_ok(), valid);
            prop_assert_eq!(code.to_string().parse::<Currency>().is_ok(), valid);
        }

        #[test]
        fn parse_never_panics(text in "\\PC{0,12}") {
            let _ = text.parse::<Currency>();
        }

        #[test]
        fn decimals_never_exceed_four(code in 1_u16..=999) {
            prop_assert!(Currency(code).decimals() <= 4);
        }
    }
}
