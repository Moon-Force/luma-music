//! 歌词语义驱动的 12 种诗意 GPU 视觉意象系统（VisualMotif）：
//! - 当歌词唱到“雨 / 爱 / 雪 / 樱花 / 星 / 火 / 海 / 月 / 雷电 / 晨曦 / 蝶翼 / 霓虹”等意象时，
//!   既可由云端 LLM 导演通过 `CueAction::Motif` 主动编排，也可由本地 0ms 语义检测器逐句实时接管，
//!   驱动 GPU 着色器与显存粒子实时绘制契合歌词意境的画廊级画面。

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualMotif {
    #[default]
    Ambient,
    Rain,
    Hearts,
    Snow,
    Petals,
    Stars,
    Fire,
    Ocean,
    Moon,
    Lightning,
    Sunbeams,
    Butterfly,
    Neon,
    Leaves,
    Lantern,
}

impl VisualMotif {
    pub const SELECTABLE: [VisualMotif; 12] = [
        Self::Rain,
        Self::Hearts,
        Self::Snow,
        Self::Petals,
        Self::Stars,
        Self::Fire,
        Self::Ocean,
        Self::Moon,
        Self::Lightning,
        Self::Sunbeams,
        Self::Butterfly,
        Self::Neon,
    ];

    pub fn gpu_id(self) -> u32 {
        match self {
            Self::Ambient => 0,
            Self::Rain => 1,
            Self::Hearts => 2,
            Self::Snow => 3,
            Self::Petals => 4,
            Self::Stars => 5,
            Self::Fire => 6,
            Self::Ocean => 7,
            Self::Moon => 8,
            Self::Lightning => 9,
            Self::Sunbeams => 10,
            Self::Butterfly => 11,
            Self::Neon => 12,
            Self::Leaves => 4,
            Self::Lantern => 12,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Ambient => "ambient",
            Self::Rain => "rain",
            Self::Hearts => "hearts",
            Self::Snow => "snow",
            Self::Petals => "petals",
            Self::Stars => "stars",
            Self::Fire => "fire",
            Self::Ocean => "ocean",
            Self::Moon => "moon",
            Self::Lightning => "lightning",
            Self::Sunbeams => "sunbeams",
            Self::Butterfly => "butterfly",
            Self::Neon => "neon",
            Self::Leaves => "leaves",
            Self::Lantern => "lantern",
        }
    }

    pub fn label_zh(self) -> &'static str {
        match self {
            Self::Ambient => "流光氛围",
            Self::Rain => "雨幕涟漪",
            Self::Hearts => "心动浮心",
            Self::Snow => "飘雪晶花",
            Self::Petals => "落英花瓣",
            Self::Stars => "星河流星",
            Self::Fire => "炽焰余烬",
            Self::Ocean => "海浪潮汐",
            Self::Moon => "诗意明月",
            Self::Lightning => "雷电风暴",
            Self::Sunbeams => "晨曦光束",
            Self::Butterfly => "流光蝶翼",
            Self::Neon => "霓虹光斑",
            Self::Leaves => "秋风落叶",
            Self::Lantern => "暖灯街角",
        }
    }

    pub fn short_zh(self) -> &'static str {
        match self {
            Self::Ambient => "氛围",
            Self::Rain => "下雨",
            Self::Hearts => "爱心",
            Self::Snow => "飘雪",
            Self::Petals => "花瓣",
            Self::Stars => "流星",
            Self::Fire => "焰火",
            Self::Ocean => "海浪",
            Self::Moon => "明月",
            Self::Lightning => "雷电",
            Self::Sunbeams => "晨光",
            Self::Butterfly => "蝶翼",
            Self::Neon => "霓虹",
            Self::Leaves => "落叶",
            Self::Lantern => "暖灯",
        }
    }

    pub fn from_str_id(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ambient" | "none" => Some(Self::Ambient),
            "rain" | "tears" | "drizzle" => Some(Self::Rain),
            "hearts" | "heart" | "love" | "romance" => Some(Self::Hearts),
            "snow" | "snowflakes" | "winter" | "frost" => Some(Self::Snow),
            "petals" | "petal" | "sakura" | "blossom" | "flowers" | "rose" => Some(Self::Petals),
            "stars" | "star" | "meteor" | "galaxy" | "shooting_stars" => Some(Self::Stars),
            "fire" | "embers" | "flame" | "flames" | "fireworks" => Some(Self::Fire),
            "ocean" | "waves" | "wave" | "sea" | "tide" => Some(Self::Ocean),
            "moon" | "moonlight" | "lunar" => Some(Self::Moon),
            "lightning" | "thunder" | "storm" => Some(Self::Lightning),
            "sunbeams" | "sun" | "sunrise" | "sunlight" | "dawn" => Some(Self::Sunbeams),
            "butterfly" | "butterflies" | "wings" | "feathers" => Some(Self::Butterfly),
            "neon" | "city" | "bokeh" => Some(Self::Neon),
            "leaves" | "leaf" | "autumn" | "wind" | "breeze" => Some(Self::Leaves),
            "lantern" | "lamp" | "streetlights" | "candle" => Some(Self::Lantern),
            _ => None,
        }
    }
}

/// 英文关键词按 ASCII 单词边界匹配，避免 "train"/"brain" 误触 rain、"earth" 误触 heart。
fn contains_ascii_word(haystack_lower: &str, word: &str) -> bool {
    let bytes = haystack_lower.as_bytes();
    let wbytes = word.as_bytes();
    if wbytes.is_empty() || wbytes.len() > bytes.len() {
        return false;
    }
    let mut i = 0;
    while i + wbytes.len() <= bytes.len() {
        if &bytes[i..i + wbytes.len()] == wbytes {
            let left_ok = i == 0 || !bytes[i - 1].is_ascii_alphabetic();
            let right_ok =
                i + wbytes.len() == bytes.len() || !bytes[i + wbytes.len()].is_ascii_alphabetic();
            if left_ok && right_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

struct MotifRule {
    motif: VisualMotif,
    cjk_strong: &'static [&'static str],
    cjk_soft: &'static [&'static str],
    en_words: &'static [&'static str],
}

const RULES: &[MotifRule] = &[
    MotifRule {
        motif: VisualMotif::Rain,
        cjk_strong: &[
            "下雨", "微雨", "细雨", "暴雨", "大雨", "小雨", "雨滴", "雨点", "雨水", "雨夜", "雨声",
            "淋雨", "雨伞", "骤雨", "烟雨", "阵雨", "泪雨", "梅雨", "雨季", "雨天", "雨下", "拦路雨",
            "眼泪", "泪光", "泪水", "饮泣", "落泪", "屋檐", "水洼", "淅淅沥沥", "滴答", "湿透",
        ],
        cjk_soft: &["雨", "泪", "泣", "哭", "撑伞", "淋湿", "伞", "涙", "泣い"],
        en_words: &[
            "rain", "raining", "rainy", "raindrop", "raindrops", "drizzle", "downpour", "tears",
            "teardrop", "crying", "cry", "weep", "umbrella", "pour", "pouring", "mist", "soaking",
        ],
    },
    MotifRule {
        motif: VisualMotif::Hearts,
        cjk_strong: &[
            "爱你", "爱情", "相爱", "恋爱", "心动", "心跳", "喜欢你", "爱意", "爱恋", "情书",
            "亲吻", "拥抱", "告白", "甜美", "浪漫", "牵手", "恋人", "爱人", "心上人", "深爱",
            "我爱", "想你", "吻你", "抱紧", "握着你手", "思念", "想念", "牵挂", "温柔", "依偎",
            "情人节", "白头", "余生", "约定", "承诺", "心仪", "钟情", "挽着", "我的爱", "你的爱",
        ],
        cjk_soft: &["爱", "恋", "吻", "甜蜜", "心房", "喜欢", "珍惜", "陪伴", "愛", "好き", "恋し"],
        en_words: &[
            "love", "loving", "loved", "lover", "heart", "hearts", "heartbeat", "kiss", "kissing",
            "darling", "sweetheart", "romance", "romantic", "embrace", "affection", "adore",
            "valentine", "forever", "tender", "beloved", "cherish", "soulmate",
        ],
    },
    MotifRule {
        motif: VisualMotif::Snow,
        cjk_strong: &[
            "下雪", "飘雪", "雪花", "初雪", "大雪", "飞雪", "白雪", "落雪", "冰雪", "霜雪",
            "冬夜", "寒冬", "雪地", "漫天雪", "寒风", "冰冷",
        ],
        cjk_soft: &["雪", "霜", "冰封", "结冰", "冬", "冻"],
        en_words: &[
            "snow", "snowing", "snowy", "snowflake", "snowflakes", "blizzard", "frost", "winter",
            "frozen", "icicle", "glacier",
        ],
    },
    MotifRule {
        motif: VisualMotif::Petals,
        cjk_strong: &[
            "樱花", "花瓣", "落花", "飞花", "桃花", "玫瑰", "花海", "绽放", "繁花", "落英",
            "花雨", "春花", "花香", "蔷薇", "小黄花", "黄花", "青花", "茉莉", "海棠", "梅花",
            "荷花", "莲花", "栀子", "桂花", "雏菊", "向日葵", "蒲公英", "花びら",
        ],
        cjk_soft: &["樱", "花开", "芬芳", "花", "桜"],
        en_words: &[
            "sakura", "petal", "petals", "blossom", "blossoms", "bloom", "blooming", "flower",
            "flowers", "rose", "roses", "cherry", "floral", "jasmine", "lily", "lotus", "dandelion",
        ],
    },
    MotifRule {
        motif: VisualMotif::Leaves,
        cjk_strong: &[
            "落叶", "秋叶", "枫叶", "梧桐", "银杏", "树叶", "刮风", "微风", "晚风", "清风",
            "秋风", "起风", "风吹", "飘着", "随风", "风筝", "垂柳", "杨柳", "枯叶", "飘落",
            "飘零", "吹散", "晚风吹",
        ],
        cjk_soft: &["风", "叶", "秋", "柳", "風"],
        en_words: &[
            "wind", "breeze", "autumn", "leaves", "leaf", "maple", "willow", "drift", "drifting",
            "blowing", "gust",
        ],
    },
    MotifRule {
        motif: VisualMotif::Stars,
        cjk_strong: &[
            "流星", "星光", "星空", "星河", "银河", "星辰", "繁星", "满天星", "宇宙", "星座",
            "星尘", "星海", "夜空", "黑夜", "午夜", "最亮的星", "璀璨", "夜色", "天际",
            "夜に駆ける", "夜空に",
        ],
        cjk_soft: &["星", "苍穹", "许愿", "夜", "空"],
        en_words: &[
            "star", "stars", "starlight", "starry", "galaxy", "meteor", "comet", "cosmos",
            "constellation", "universe", "nebula", "stardust", "twilight", "shine", "yellow",
        ],
    },
    MotifRule {
        motif: VisualMotif::Fire,
        cjk_strong: &[
            "火焰", "燃烧", "烈焰", "余烬", "焰火", "烟花", "火花", "篝火", "滚烫", "炙热",
            "灼热", "焚烧", "火海", "烈火", "花火", "星火",
        ],
        cjk_soft: &["火", "焰", "燃", "炽热", "炎", "烧"],
        en_words: &[
            "fire", "flame", "flames", "burn", "burning", "blaze", "blazing", "ember", "embers",
            "spark", "sparks", "firework", "fireworks", "inferno", "bonfire",
        ],
    },
    MotifRule {
        motif: VisualMotif::Ocean,
        cjk_strong: &[
            "海浪", "大海", "潮汐", "浪花", "海面", "海岸", "海风", "港湾", "海边", "蓝海",
            "波浪", "潮水", "深海", "沧海", "隔江", "江面", "河面", "湖面", "溪水", "纸船",
            "小船", "孤舟", "渡口", "扁舟", "蓝鲸", "波光",
        ],
        cjk_soft: &["海", "浪", "潮", "江", "河", "舟", "涟漪", "波"],
        en_words: &[
            "ocean", "sea", "wave", "waves", "tide", "tides", "harbor", "harbour", "shore",
            "coast", "surf", "beach", "ripple", "ripples", "river", "lake", "boat", "whale",
            "water",
        ],
    },
    MotifRule {
        motif: VisualMotif::Moon,
        cjk_strong: &[
            "月亮", "明月", "满月", "月光", "月色", "弯月", "新月", "残月", "月影", "皓月",
            "赏月", "月儿", "清辉", "玉盘", "月下",
        ],
        cjk_soft: &["月"],
        en_words: &["moon", "moonlight", "moonlit", "lunar", "crescent"],
    },
    MotifRule {
        motif: VisualMotif::Lightning,
        cjk_strong: &["闪电", "雷电", "雷声", "打雷", "风暴", "暴风雨", "雷鸣", "霹雳", "电光", "狂风"],
        cjk_soft: &["雷", "电闪"],
        en_words: &["lightning", "thunder", "thunderstorm", "storm", "stormy", "tempest", "electric"],
    },
    MotifRule {
        motif: VisualMotif::Sunbeams,
        cjk_strong: &[
            "阳光", "太阳", "晨曦", "黎明", "日出", "破晓", "暖阳", "晴天", "朝阳", "曙光",
            "夕阳", "晚霞", "金光", "黄昏", "落日", "余晖", "天亮", "炊烟",
        ],
        cjk_soft: &["晴朗", "清晨", "光线", "白昼", "光"],
        en_words: &[
            "sun", "sunlight", "sunshine", "sunrise", "sunbeam", "sunbeams", "dawn", "daybreak",
            "morning", "golden", "rays", "radiance", "sunset",
        ],
    },
    MotifRule {
        motif: VisualMotif::Butterfly,
        cjk_strong: &[
            "蝴蝶", "彩蝶", "化蝶", "翅膀", "羽翼", "飞舞", "飞翔", "羽毛", "展翅", "振翅",
            "翩翩", "麻雀", "飞鸟", "白鸽", "燕子", "青鸟",
        ],
        cjk_soft: &["蝶", "翼", "羽", "鸟", "雀"],
        en_words: &[
            "butterfly", "butterflies", "wing", "wings", "feather", "feathers", "flutter", "soar",
            "flying", "bird", "birds", "sparrow",
        ],
    },
    MotifRule {
        motif: VisualMotif::Lantern,
        cjk_strong: &[
            "街头", "街角", "路灯", "灯火", "万家灯火", "熄灭", "窗灯", "窗前", "灯笼", "天灯",
            "孔明灯", "烛光", "暖灯", "车站", "月台", "小酒馆", "电线杆", "玉林路", "灯光",
            "晚灯", "孤灯",
        ],
        cjk_soft: &["灯", "窗", "街", "巷", "烛"],
        en_words: &[
            "lamp", "lantern", "street", "streetlights", "candle", "window", "station", "porch",
            "lights",
        ],
    },
    MotifRule {
        motif: VisualMotif::Neon,
        cjk_strong: &["霓虹", "车灯", "都市", "霓虹灯", "橱窗", "城市夜景", "高楼", "摩天轮", "地铁", "天台"],
        cjk_soft: &["城市", "街道", "公路", "路口"],
        en_words: &["neon", "city", "citylights", "downtown", "cyber", "skyline", "ferris", "subway"],
    },
];

/// 对单行歌词（含双语译文）进行 0ms 实时多意象语义识别：
/// 按命中分值降序返回前 1–2 个强意象（如 "I set fire to the rain" 同时返回 `[Fire, Rain]`，
/// "雨下整夜 我的爱溢出就像雨水" 同时返回 `[Rain, Hearts]`）。
pub fn detect_lyric_motifs_multi(line_text: &str, translation: Option<&str>) -> Vec<(VisualMotif, f32)> {
    let combined_raw = match translation {
        Some(tr) if !tr.is_empty() => format!("{line_text} {tr}"),
        _ => line_text.to_string(),
    };
    let combined_lower = combined_raw.to_lowercase();
    let mut scored: Vec<(VisualMotif, f32)> = Vec::new();

    for rule in RULES {
        let mut score = 0.0f32;
        for &kw in rule.cjk_strong {
            if combined_raw.contains(kw) {
                score += 2.6;
            }
        }
        for &kw in rule.cjk_soft {
            if combined_raw.contains(kw) {
                score += 1.25;
            }
        }
        for &ew in rule.en_words {
            if contains_ascii_word(&combined_lower, ew) {
                score += 2.2;
            }
        }
        if score > 0.0 {
            scored.push((rule.motif, score));
        }
    }

    scored.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut out = Vec::new();
    if let Some(&(m1, s1)) = scored.first() {
        out.push((m1, (0.66 + s1 * 0.12).min(1.0)));
        if let Some(&(m2, s2)) = scored.get(1) {
            if s2 >= 1.25 && m2 != m1 {
                out.push((m2, (0.62 + s2 * 0.10).min(0.95)));
            }
        }
    }
    out
}

/// 对单行歌词（含双语译文）进行 0ms 实时语义意象识别，返回主意象与强度 (0.6..1.0)。
pub fn detect_lyric_motif(line_text: &str, translation: Option<&str>) -> Option<(VisualMotif, f32)> {
    detect_lyric_motifs_multi(line_text, translation).into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_rain_hearts_snow_petals_stars_and_avoids_false_substrings() {
        assert_eq!(
            detect_lyric_motif("窗外下起了绵绵细雨", None).map(|x| x.0),
            Some(VisualMotif::Rain)
        );
        assert_eq!(
            detect_lyric_motif("心里涌起温柔的爱意与心跳", None).map(|x| x.0),
            Some(VisualMotif::Hearts)
        );
        assert_eq!(
            detect_lyric_motif("Falling in love with your heartbeat", None).map(|x| x.0),
            Some(VisualMotif::Hearts)
        );
        assert_eq!(
            detect_lyric_motif("初雪轻轻落满屋檐", None).map(|x| x.0),
            Some(VisualMotif::Snow)
        );
        assert_eq!(
            detect_lyric_motif("樱花瓣随春风飞舞", None).map(|x| x.0),
            Some(VisualMotif::Petals)
        );
        assert_eq!(
            detect_lyric_motif("流星划过璀璨星河", None).map(|x| x.0),
            Some(VisualMotif::Stars)
        );
        // 避免英文子串误匹配："train" 不含独立单词 "rain"，"earth" 不含独立单词 "heart"
        assert_eq!(detect_lyric_motif("The midnight train crosses the earth", None), None);
    }

    #[test]
    fn recognizes_six_real_songs_poetic_and_multi_motif_lyrics() {
        // 1. 《晴天》真实诗意歌词
        assert_eq!(
            detect_lyric_motif("故事的小黄花 从出生那年就飘着", None).map(|x| x.0),
            Some(VisualMotif::Petals)
        );
        assert_eq!(
            detect_lyric_motif("刮风这天 我试过握着你手", None).map(|x| x.0),
            Some(VisualMotif::Leaves)
        );
        assert_eq!(
            detect_lyric_motif("但偏偏 雨渐渐 大到我看你不见", None).map(|x| x.0),
            Some(VisualMotif::Rain)
        );
        // 2. 《青花瓷》
        assert_eq!(
            detect_lyric_motif("天青色等烟雨 而我在等你", None).map(|x| x.0),
            Some(VisualMotif::Rain)
        );
        assert_eq!(
            detect_lyric_motif("炊烟袅袅升起 隔江千万里", None).map(|x| x.0),
            Some(VisualMotif::Ocean)
        );
        // 3. 《七里香》双意象叠加：雨 + 爱！
        let qilixiang = detect_lyric_motifs_multi("雨下整夜 我的爱溢出就像雨水", None);
        assert!(qilixiang.iter().any(|x| x.0 == VisualMotif::Rain));
        assert!(qilixiang.iter().any(|x| x.0 == VisualMotif::Hearts));
        assert_eq!(
            detect_lyric_motif("院子落叶 跟我的思念厚厚一叠", None).map(|x| x.0),
            Some(VisualMotif::Leaves)
        );
        // 4. 《夜空中最亮的星》
        assert_eq!(
            detect_lyric_motif("夜空中最亮的星 能否听清", None).map(|x| x.0),
            Some(VisualMotif::Stars)
        );
        // 5. 《成都》真实街景
        assert_eq!(
            detect_lyric_motif("和我在成都的街头走一走 直到所有的灯都熄灭了也不停留", None).map(|x| x.0),
            Some(VisualMotif::Lantern)
        );
        // 6. Adele《Set Fire to the Rain》双语双意象叠加：火 + 雨！
        let adele = detect_lyric_motifs_multi("I set fire to the rain", Some("我在雨中燃起烈火"));
        assert!(adele.iter().any(|x| x.0 == VisualMotif::Fire));
        assert!(adele.iter().any(|x| x.0 == VisualMotif::Rain));
        // 7. YOASOBI《夜に駆ける》日语+中文双语
        let yoasobi = detect_lyric_motif("沈むように溶けてゆくように 二人だけの空が広がる夜に", Some("如沉落般消融 只属于二人的夜空展开"));
        assert_eq!(yoasobi.map(|x| x.0), Some(VisualMotif::Stars));
    }
}
