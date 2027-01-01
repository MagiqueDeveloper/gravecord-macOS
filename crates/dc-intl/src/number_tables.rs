//! What `Intl.NumberFormat` writes around the digits, per language: currency symbols, where a sign stands and the compact
//! units, as Chromium has them from ICU (CLDR 48).

/// The symbol most languages write for a currency. One that is not here is written as its code.
pub const SYMBOLS: &str = "BRL=R$ CAD=CA$ CNY=CN¥ EUR=€ GBP=£ HKD=HK$ ILS=₪ INR=₹ KRW=₩ MXN=MX$ NZD=NZ$ TWD=NT$ USD=US$ VND=₫ XAF=FCFA XCD=EC$ XOF=F\u{202f}CFA XPF=CFPF";

/// Where a language writes another symbol than `SYMBOLS`.
pub fn own_symbols(locale: &str) -> &'static str {
    match locale {
        "en-US" => "AUD=A$ JPY=¥ PHP=₱ USD=$",
        "en-GB" => "AUD=A$ JPY=JP¥ PHP=₱",
        "bg" => "BGN=лв. BRL=BRL CAD=CAD CNY=CNY GBP=GBP HKD=HKD ILS=ILS INR=INR KRW=KRW MXN=MXN NZD=NZD TWD=TWD USD=щ.д. VND=VND XCD=XCD",
        "cs" => "AUD=AU$ CZK=Kč ILS=ILS INR=INR JPY=JP¥ VND=VND",
        "da" => "AUD=AU$ DKK=kr. JPY=JP¥ THB=฿",
        "de" => "AUD=AU$ JPY=¥ THB=฿ USD=$",
        "el" => "AUD=A$ JPY=JP¥ THB=฿ USD=$",
        "es-419" => "BRL=BRL CAD=CAD CNY=CNY EUR=EUR GBP=GBP HKD=HKD ILS=ILS INR=INR KRW=KRW MXN=MXN NZD=NZD TWD=TWD USD=USD VND=VND XAF=XAF XCD=XCD XOF=XOF",
        "es-ES" => "BRL=BRL CAD=CAD CNY=CNY GBP=GBP HKD=HKD ILS=ILS INR=INR KRW=KRW MXN=MXN NZD=NZD THB=฿ TWD=TWD XAF=XAF XCD=XCD XOF=XOF",
        "fi" => "BRL=BRL CAD=CAD CNY=CNY HKD=HKD ILS=ILS INR=INR JPY=¥ KRW=KRW MXN=MXN NZD=NZD TWD=TWD USD=$ VND=VND XCD=XCD XPF=XPF",
        "fr" => "ARS=$AR AUD=$AU BMD=$BM BND=$BN BZD=$BZ CAD=$CA CLP=$CL CNY=CNY COP=$CO FJD=$FJ FKP=£FK GBP=£GB GIP=£GI HKD=HKD LBP=£LB MXN=$MX NAD=$NA NZD=$NZ SBD=$SB SGD=$SG SRD=$SR TTD=$TT TWD=TWD USD=$US UYU=$UY WST=$WS XCD=XCD XPF=FCFP",
        "hi" => "AUD=A$ JPY=JP¥ THB=฿ USD=$",
        "hr" => "BRL=BRL CAD=CAD CNY=CNY GBP=GBP HKD=HKD HRK=kn ILS=ILS INR=INR KRW=KRW MXN=MXN NZD=NZD TWD=TWD USD=USD VND=VND XCD=XCD XPF=XPF",
        "hu" => "BRL=BRL CAD=CAD CNY=CNY EUR=EUR GBP=GBP HKD=HKD HUF=Ft ILS=ILS INR=INR JPY=¥ KRW=KRW MXN=MXN NZD=NZD TWD=TWD USD=USD VND=VND XCD=XCD",
        "id" => "AUD=AU$ IDR=Rp INR=Rs JPY=JP¥ THB=฿",
        "it" => "AUD=A$ BRL=BRL HKD=HKD INR=INR KRW=KRW MXN=MXN PHP=₱ THB=฿ TWD=TWD USD=USD VND=VND",
        "ja" => "AUD=A$ CNY=元 JPY=￥ USD=$",
        "ko" => "AUD=AU$ JPY=JP¥",
        "lt" => "BRL=BRL CAD=CAD CNY=CNY GBP=GBP HKD=HKD ILS=ILS INR=INR KRW=KRW MXN=MXN NZD=NZD TWD=TWD USD=USD VND=VND XAF=XAF XCD=XCD XOF=XOF XPF=XPF",
        "nl" => "AUD=AU$ CAD=C$ FJD=FJ$ JPY=JP¥ SBD=SI$ THB=฿ XPF=XPF",
        "no" => "BRL=BRL CAD=CAD CNY=CNY HKD=HKD ILS=ILS INR=INR KRW=KRW MXN=MXN NOK=kr NZD=NZD TWD=TWD USD=USD VND=VND XAF=XAF XCD=XCD XPF=XPF",
        "pl" => "CAD=CAD CNY=CNY GBP=GBP HKD=HKD ILS=ILS INR=INR KRW=KRW MXN=MXN NZD=NZD PLN=zł TWD=TWD USD=USD VND=VND",
        "pt-BR" => "AUD=AU$ JPY=JP¥ THB=฿",
        "ro" => "BRL=BRL CAD=CAD CNY=CNY EUR=EUR GBP=GBP HKD=HKD ILS=ILS INR=INR KRW=KRW MXN=MXN NZD=NZD TWD=TWD USD=USD VND=VND XCD=XCD",
        "ru" => "AUD=A$ JPY=¥ RUB=₽ THB=฿ TMT=ТМТ UAH=₴ USD=$",
        "sv-SE" => "BBD=Bds$ BMD=BM$ BRL=BR$ BSD=BS$ BZD=BZ$ CNY=CNY DKK=Dkr DOP=RD$ EGP=EG£ GBP=GBP HKD=HKD INR=INR ISK=Ikr JMD=JM$ KRW=KRW NOK=Nkr NZD=NZD SEK=kr TWD=TWD VND=VND",
        "th" => "AUD=AU$ JPY=¥ THB=฿",
        "tr" => "AUD=AU$ JPY=¥ THB=฿ TRY=₺ USD=$",
        "uk" => "BRL=BRL CAD=CAD CNY=CNY EUR=EUR GBP=GBP HKD=HKD ILS=ILS INR=INR JPY=¥ KRW=KRW MXN=MXN NZD=NZD TWD=TWD UAH=₴ USD=USD VND=VND XCD=XCD",
        "vi" => "AUD=AU$ JPY=¥ THB=฿",
        "zh-CN" => "AUD=AU$ CNY=¥ JPY=JP¥",
        "zh-TW" => "AUD=AU$ JPY=¥ KRW=￦ TWD=$",
        _ => "",
    }
}

/// `Intl.NumberFormat`'s compact short units of a language: from which power of ten, the power of ten the number is
/// divided by, and what stands after it.
pub fn compact_units(locale: &str) -> &'static [(i32, i32, &'static str)] {
    match locale {
        "en-US" => &[(3, 3, "K"), (6, 6, "M"), (9, 9, "B"), (12, 12, "T")],
        "en-GB" => &[(3, 3, "k"), (6, 6, "m"), (9, 9, "bn"), (12, 12, "tn")],
        "bg" => &[(3, 3, "\u{a0}хил."), (6, 6, "\u{a0}млн."), (9, 9, "\u{a0}млрд."), (12, 12, "\u{a0}трлн.")],
        "cs" => &[(3, 3, "\u{a0}tis."), (6, 6, "\u{a0}mil."), (9, 9, "\u{a0}mld."), (12, 12, "\u{a0}bil.")],
        "da" => &[(3, 3, "\u{a0}t"), (6, 6, "\u{a0}mio."), (9, 9, "\u{a0}mia."), (12, 12, "\u{a0}bio.")],
        "de" => &[(6, 6, "\u{a0}Mio."), (9, 9, "\u{a0}Mrd."), (12, 12, "\u{a0}Bio.")],
        "el" => &[(3, 3, "\u{a0}χιλ."), (6, 6, "\u{a0}εκ."), (9, 9, "\u{a0}δισ."), (12, 12, "\u{a0}τρισ.")],
        "es-419" => &[(3, 3, "\u{a0}K"), (4, 3, "\u{a0}k"), (6, 6, "\u{a0}M"), (10, 9, "\u{a0}mil\u{a0}M"), (12, 12, "\u{a0}B")],
        "es-ES" => &[(3, 3, "\u{a0}mil"), (6, 6, "\u{a0}M"), (10, 9, "\u{a0}mil\u{a0}M"), (12, 12, "\u{a0}B")],
        "fi" => &[(3, 3, "\u{a0}t."), (6, 6, "\u{a0}milj."), (9, 9, "\u{a0}mrd."), (12, 12, "\u{a0}bilj.")],
        "fr" => &[(3, 3, "\u{a0}k"), (6, 6, "\u{a0}M"), (9, 9, "\u{a0}Md"), (12, 12, "\u{a0}Bn")],
        "hi" => &[(3, 3, "\u{a0}हज़ार"), (5, 5, "\u{a0}लाख"), (7, 7, "\u{a0}क॰"), (9, 9, "\u{a0}अ॰"), (11, 11, "\u{a0}ख॰"), (13, 13, "\u{a0}नील")],
        "hr" => &[(3, 3, "\u{a0}tis."), (6, 6, "\u{a0}mil."), (9, 9, "\u{a0}mlr."), (12, 12, "\u{a0}bil.")],
        "hu" => &[(3, 3, "\u{a0}E"), (6, 6, "\u{a0}M"), (9, 9, "\u{a0}Mrd"), (12, 12, "\u{a0}B")],
        "id" => &[(3, 3, "\u{a0}rb"), (6, 6, "\u{a0}jt"), (9, 9, "\u{a0}M"), (12, 12, "\u{a0}T")],
        "it" => &[(3, 3, "K"), (6, 6, "\u{a0}Mln"), (9, 9, "\u{a0}Mld"), (12, 12, "\u{a0}Bln")],
        "ja" => &[(4, 4, "万"), (8, 8, "億"), (12, 12, "兆")],
        "ko" => &[(3, 3, "천"), (4, 4, "만"), (8, 8, "억"), (12, 12, "조")],
        "lt" => &[(3, 3, "\u{a0}tūkst."), (6, 6, "\u{a0}mln."), (9, 9, "\u{a0}mlrd."), (12, 12, "\u{a0}trln.")],
        "nl" => &[(3, 3, "K"), (6, 6, "\u{a0}mln."), (9, 9, "\u{a0}mld."), (12, 12, "\u{a0}bln.")],
        "no" => &[(3, 3, "k"), (6, 6, "\u{a0}mill."), (9, 9, "\u{a0}mrd."), (12, 12, "\u{a0}bill.")],
        "pl" => &[(3, 3, "\u{a0}tys."), (6, 6, "\u{a0}mln"), (9, 9, "\u{a0}mld"), (12, 12, "\u{a0}bln")],
        "pt-BR" => &[(3, 3, "\u{a0}mil"), (6, 6, "\u{a0}mi"), (9, 9, "\u{a0}bi"), (12, 12, "\u{a0}tri")],
        "ro" => &[(3, 3, "\u{a0}K"), (6, 6, "\u{a0}mil."), (9, 9, "\u{a0}mld."), (12, 12, "\u{a0}tril.")],
        "ru" => &[(3, 3, "\u{a0}тыс."), (6, 6, "\u{a0}млн"), (9, 9, "\u{a0}млрд"), (12, 12, "\u{a0}трлн")],
        "sv-SE" => &[(3, 3, "\u{a0}tn"), (6, 6, "\u{a0}mn"), (9, 9, "\u{a0}md"), (12, 12, "\u{a0}bn")],
        "th" => &[(3, 3, "K"), (6, 6, "M"), (9, 9, "B"), (12, 12, "T")],
        "tr" => &[(3, 3, "\u{a0}B"), (6, 6, "\u{a0}Mn"), (9, 9, "\u{a0}Mr"), (12, 12, "\u{a0}Tn")],
        "uk" => &[(3, 3, "\u{a0}тис."), (6, 6, "\u{a0}млн"), (9, 9, "\u{a0}млрд"), (12, 12, "\u{a0}трлн")],
        "vi" => &[(3, 3, "\u{a0}N"), (6, 6, "\u{a0}Tr"), (9, 9, "\u{a0}T"), (12, 12, "\u{a0}NT")],
        "zh-CN" => &[(4, 4, "万"), (8, 8, "亿"), (12, 12, "万亿")],
        "zh-TW" => &[(4, 4, "萬"), (8, 8, "億"), (12, 12, "兆")],
        _ => &[(3, 3, "K"), (6, 6, "M"), (9, 9, "B"), (12, 12, "T")],
    }
}

/// The narrow hour, minute, second and millisecond of `Intl.DurationFormat`: what follows the number, and before the
/// `|` what follows a one where that differs.
pub fn duration_units(locale: &str) -> [&'static str; 4] {
    match locale {
        "bg" => [" ч", " мин", " с", " мсек"],
        "cs" | "hr" | "ro" => [" h", " m", " s", " ms"],
        "da" => [" t", " m", " s", " ms"],
        "de" => ["h", " Min.", " Sek.", "ms| ms"],
        "el" => [" ώ", " λ", " δ", " ms"],
        "es-419" | "es-ES" | "fr" | "it" => ["h", "min", "s", "ms"],
        "fi" => ["t", "min", "s", "ms"],
        "hi" => [" घं", " मि", " से", " मि॰से॰"],
        "hu" => [" ó", " p", " mp", " ms"],
        "id" => [" j", " mnt", " dtk", " md"],
        "ko" => ["시간", "분", "초", "ms"],
        "lt" => [" h", " min.", " s", " ms"],
        "nl" => [" u", " m", " s", " ms"],
        "no" => ["t", "m", "s", "ms"],
        "pl" | "pt-BR" => [" h", " min", " s", " ms"],
        "ru" => [" ч", " мин", " с", " мс"],
        "th" => ["ชม.", "นาที", "วิ", " มิลลิวิ"],
        "tr" => [" sa|s", "d", "sn", "msn"],
        "uk" => ["г", "х", "с", "мс"],
        "vi" => [" giờ", " phút", " giây", " mili giây"],
        "zh-CN" => ["小时", "分钟", "秒", "ms"],
        "zh-TW" => [" 小時", " 分鐘", " 秒", " 毫秒"],
        _ => ["h", "m", "s", "ms"],
    }
}

/// Between the units of a duration: in the middle, between two, and before the last of more.
pub fn duration_joins(locale: &str) -> [&'static str; 3] {
    match locale {
        "bg" => [", ", " и ", ", "],
        "da" => [", ", " og ", " og "],
        "de" => [", ", ", ", " und "],
        "hi" => [", ", " ", " "],
        "hu" => [", ", " és ", " és "],
        "id" | "nl" | "no" | "ro" => [", ", ", ", ", "],
        "ja" | "zh-CN" | "zh-TW" => ["", "", ""],
        "pl" => [", ", " i ", " i "],
        "uk" => [", ", " і ", " і "],
        _ => [" ", " ", " "],
    }
}
