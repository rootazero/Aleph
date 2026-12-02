//! Bundled voice catalogs, independent of vendor clients.

use crate::VoiceInfo;

pub fn azure_speech() -> Vec<VoiceInfo> {
    const VOICES: &[(&str, &str, &str, &str)] = &[
        (
            "en-US-JennyNeural",
            "Jenny",
            "female",
            "US English, conversational",
        ),
        ("en-US-GuyNeural", "Guy", "male", "US English, news anchor"),
        ("en-US-AriaNeural", "Aria", "female", "US English, friendly"),
        ("en-US-DavisNeural", "Davis", "male", "US English, neutral"),
        ("en-GB-SoniaNeural", "Sonia", "female", "UK English"),
        ("en-GB-RyanNeural", "Ryan", "male", "UK English"),
        (
            "zh-CN-XiaoxiaoNeural",
            "Xiaoxiao",
            "female",
            "Mandarin Chinese, cheerful",
        ),
        (
            "zh-CN-YunxiNeural",
            "Yunxi",
            "male",
            "Mandarin Chinese, lively",
        ),
        ("ja-JP-NanamiNeural", "Nanami", "female", "Japanese"),
        ("ja-JP-KeitaNeural", "Keita", "male", "Japanese"),
        ("ko-KR-SunHiNeural", "Sun-Hi", "female", "Korean"),
        ("ko-KR-InJoonNeural", "In-Joon", "male", "Korean"),
        ("fr-FR-DeniseNeural", "Denise", "female", "French"),
        ("fr-FR-HenriNeural", "Henri", "male", "French"),
        ("de-DE-KatjaNeural", "Katja", "female", "German"),
        ("de-DE-ConradNeural", "Conrad", "male", "German"),
        ("es-ES-ElviraNeural", "Elvira", "female", "Spanish (Spain)"),
        ("es-MX-DaliaNeural", "Dalia", "female", "Spanish (Mexico)"),
        (
            "pt-BR-FranciscaNeural",
            "Francisca",
            "female",
            "Brazilian Portuguese",
        ),
        ("it-IT-ElsaNeural", "Elsa", "female", "Italian"),
    ];
    VOICES
        .iter()
        .map(|(id, name, gender, desc)| VoiceInfo {
            id: (*id).into(),
            name: (*name).into(),
            gender: (*gender).into(),
            description: (*desc).into(),
        })
        .collect()
}

pub fn cartesia() -> Vec<VoiceInfo> {
    const VOICES: &[(&str, &str, &str, &str)] = &[
        (
            "694f9389-aac1-45b6-b726-9d9369183238",
            "American English",
            "female",
            "Sonic Turbo, en-US, female",
        ),
        (
            "a0e99841-438c-4a64-b679-ae501e7d6091",
            "Barbershop",
            "male",
            "Vintage, slightly raspy male",
        ),
        (
            "e00d0e4c-a5c8-443f-a8a3-473eb9a62355",
            "Sophie",
            "female",
            "Warm, conversational en-US female",
        ),
        (
            "79a125e8-cd45-4c13-8a67-188112f4dd22",
            "British Lady",
            "female",
            "RP British female",
        ),
        (
            "87748186-23bb-4158-a1eb-332911b0b708",
            "Wise Woman",
            "female",
            "Mature, calm female",
        ),
        (
            "2ee87190-8f84-4925-97da-e52547f9462c",
            "Child",
            "neutral",
            "Young voice, gender-neutral",
        ),
        (
            "248be419-c632-4f23-adf1-5324ed7dbf1d",
            "Tutorial Narrator",
            "male",
            "Clear, instructional",
        ),
    ];
    VOICES
        .iter()
        .map(|(id, name, gender, desc)| VoiceInfo {
            id: (*id).into(),
            name: (*name).into(),
            gender: (*gender).into(),
            description: (*desc).into(),
        })
        .collect()
}

pub fn deepgram_tts() -> Vec<VoiceInfo> {
    const VOICES: &[(&str, &str, &str, &str)] = &[
        (
            "aura-asteria-en",
            "Asteria",
            "female",
            "Clear and professional (US English)",
        ),
        (
            "aura-luna-en",
            "Luna",
            "female",
            "Polite and friendly (US English)",
        ),
        (
            "aura-stella-en",
            "Stella",
            "female",
            "Warm and engaging (US English)",
        ),
        (
            "aura-athena-en",
            "Athena",
            "female",
            "Mature and authoritative (UK English)",
        ),
        (
            "aura-hera-en",
            "Hera",
            "female",
            "Calm and assured (US English)",
        ),
        (
            "aura-orion-en",
            "Orion",
            "male",
            "Approachable and clear (US English)",
        ),
        (
            "aura-arcas-en",
            "Arcas",
            "male",
            "Natural and casual (US English)",
        ),
        (
            "aura-perseus-en",
            "Perseus",
            "male",
            "Confident and resonant (US English)",
        ),
        ("aura-angus-en", "Angus", "male", "Warm Irish accent"),
        (
            "aura-orpheus-en",
            "Orpheus",
            "male",
            "Mellow and reassuring (US English)",
        ),
        ("aura-helios-en", "Helios", "male", "Crisp UK English"),
        (
            "aura-zeus-en",
            "Zeus",
            "male",
            "Deep and commanding (US English)",
        ),
    ];
    VOICES
        .iter()
        .map(|(id, name, gender, desc)| VoiceInfo {
            id: (*id).into(),
            name: (*name).into(),
            gender: (*gender).into(),
            description: (*desc).into(),
        })
        .collect()
}

pub fn elevenlabs() -> Vec<VoiceInfo> {
    vec![
        VoiceInfo {
            id: "rachel".into(),
            name: "Rachel".into(),
            gender: "female".into(),
            description: "Calm, young".into(),
        },
        VoiceInfo {
            id: "domi".into(),
            name: "Domi".into(),
            gender: "female".into(),
            description: "Strong, confident".into(),
        },
        VoiceInfo {
            id: "bella".into(),
            name: "Bella".into(),
            gender: "female".into(),
            description: "Soft, warm".into(),
        },
        VoiceInfo {
            id: "antoni".into(),
            name: "Antoni".into(),
            gender: "male".into(),
            description: "Crisp, well-rounded".into(),
        },
        VoiceInfo {
            id: "elli".into(),
            name: "Elli".into(),
            gender: "female".into(),
            description: "Emotional, young".into(),
        },
        VoiceInfo {
            id: "josh".into(),
            name: "Josh".into(),
            gender: "male".into(),
            description: "Deep, warm".into(),
        },
        VoiceInfo {
            id: "arnold".into(),
            name: "Arnold".into(),
            gender: "male".into(),
            description: "Crisp, bold".into(),
        },
        VoiceInfo {
            id: "adam".into(),
            name: "Adam".into(),
            gender: "male".into(),
            description: "Deep, narrative".into(),
        },
        VoiceInfo {
            id: "sam".into(),
            name: "Sam".into(),
            gender: "male".into(),
            description: "Raspy, young".into(),
        },
    ]
}

pub fn minimax_tts() -> Vec<VoiceInfo> {
    const VOICES: &[(&str, &str, &str, &str)] = &[
        (
            "Chinese (Mandarin)_Gentle_Boy",
            "温柔男声",
            "male",
            "Mandarin, gentle male",
        ),
        (
            "Chinese (Mandarin)_Steady_Boy",
            "沉稳男声",
            "male",
            "Mandarin, steady male",
        ),
        (
            "Chinese (Mandarin)_Warm_Girl",
            "温暖女声",
            "female",
            "Mandarin, warm female",
        ),
        (
            "Chinese (Mandarin)_Lively_Girl",
            "活泼女声",
            "female",
            "Mandarin, lively female",
        ),
        (
            "English_expressive_narrator",
            "Expressive Narrator",
            "neutral",
            "English, expressive narrator",
        ),
        (
            "Wise_Woman",
            "Wise Woman",
            "female",
            "English, calm and wise",
        ),
        (
            "Friendly_Person",
            "Friendly Person",
            "neutral",
            "English, warm and friendly",
        ),
        (
            "Deep_Voice_Man",
            "Deep Voice Man",
            "male",
            "English, deep male",
        ),
        ("Calm_Woman", "Calm Woman", "female", "English, calm female"),
        ("Casual_Guy", "Casual Guy", "male", "English, relaxed male"),
        ("Patient_Man", "Patient Man", "male", "English, gentle male"),
    ];
    VOICES
        .iter()
        .map(|(id, name, gender, desc)| VoiceInfo {
            id: (*id).into(),
            name: (*name).into(),
            gender: (*gender).into(),
            description: (*desc).into(),
        })
        .collect()
}

pub fn volcengine_tts() -> Vec<VoiceInfo> {
    const VOICES: &[(&str, &str, &str, &str)] = &[
        (
            "zh_female_cancan_mars_bigtts",
            "灿灿",
            "female",
            "Mandarin, bright female",
        ),
        (
            "zh_female_qingxinnvsheng_mars_bigtts",
            "清新女声",
            "female",
            "Mandarin, fresh female",
        ),
        (
            "zh_female_linjia_mars_bigtts",
            "邻家女声",
            "female",
            "Mandarin, girl-next-door",
        ),
        (
            "zh_male_wennuanahu_moon_bigtts",
            "温暖阿虎",
            "male",
            "Mandarin, warm male",
        ),
        (
            "zh_male_shaonianzixin_moon_bigtts",
            "少年梓辛",
            "male",
            "Mandarin, youthful male",
        ),
        (
            "zh_female_shuangkuaisisi_moon_bigtts",
            "爽快思思",
            "female",
            "Mandarin, lively female",
        ),
        (
            "en_female_anna_mars_bigtts",
            "Anna",
            "female",
            "English, natural female",
        ),
        (
            "en_male_adam_mars_bigtts",
            "Adam",
            "male",
            "English, natural male",
        ),
    ];
    VOICES
        .iter()
        .map(|(id, name, gender, desc)| VoiceInfo {
            id: (*id).into(),
            name: (*name).into(),
            gender: (*gender).into(),
            description: (*desc).into(),
        })
        .collect()
}

pub fn openai_tts() -> Vec<VoiceInfo> {
    vec![
        VoiceInfo {
            id: "alloy".into(),
            name: "Alloy".into(),
            gender: "neutral".into(),
            description: "Neutral and balanced".into(),
        },
        VoiceInfo {
            id: "echo".into(),
            name: "Echo".into(),
            gender: "neutral".into(),
            description: "Warm and conversational".into(),
        },
        VoiceInfo {
            id: "fable".into(),
            name: "Fable".into(),
            gender: "neutral".into(),
            description: "Expressive and dramatic".into(),
        },
        VoiceInfo {
            id: "onyx".into(),
            name: "Onyx".into(),
            gender: "neutral".into(),
            description: "Deep and authoritative".into(),
        },
        VoiceInfo {
            id: "nova".into(),
            name: "Nova".into(),
            gender: "neutral".into(),
            description: "Friendly and upbeat".into(),
        },
        VoiceInfo {
            id: "shimmer".into(),
            name: "Shimmer".into(),
            gender: "neutral".into(),
            description: "Clear and professional".into(),
        },
    ]
}
