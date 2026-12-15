using System.Globalization;

namespace Oyna.WinUI;

/// <summary>
/// Localized UI copy for English (default/fallback), Uzbek (Latin), and Russian
/// (Task 27 &amp; Task 28 §2, §4.1). Kept free of WinUI types so unit tests can
/// validate every key and onboarding step ID against <c>docs/onboarding/steps.json</c>.
/// </summary>
internal static class Strings
{
    internal const string LangEnglish = "en";
    internal const string LangUzbek = "uz";
    internal const string LangRussian = "ru";

    private static string _language = DetectSystemLanguage();

    internal static string Language
    {
        get => _language;
        set => _language = NormalizeLanguage(value);
    }

    internal static IReadOnlyList<string> SupportedLanguages { get; } =
        [LangEnglish, LangUzbek, LangRussian];

    internal static string NormalizeLanguage(string? code)
    {
        if (string.IsNullOrWhiteSpace(code))
        {
            return LangEnglish;
        }
        var lower = code.Trim().ToLowerInvariant();
        if (lower.StartsWith("uz", StringComparison.Ordinal))
        {
            return LangUzbek;
        }
        if (lower.StartsWith("ru", StringComparison.Ordinal))
        {
            return LangRussian;
        }
        return LangEnglish;
    }

    private static string DetectSystemLanguage() =>
        NormalizeLanguage(CultureInfo.CurrentUICulture.TwoLetterISOLanguageName);

    internal static string Get(string key, string? language = null)
    {
        var lang = language is null ? _language : NormalizeLanguage(language);
        if (Table.TryGetValue(lang, out var dict) && dict.TryGetValue(key, out var value))
        {
            return value;
        }
        if (Table[LangEnglish].TryGetValue(key, out var fallback))
        {
            return fallback;
        }
        return key;
    }

    internal static string Format(string key, params object[] args) =>
        string.Format(CultureInfo.CurrentCulture, Get(key), args);

    internal static bool HasKey(string language, string key)
    {
        var lang = NormalizeLanguage(language);
        return Table.TryGetValue(lang, out var dict) &&
               dict.TryGetValue(key, out var val) &&
               !string.IsNullOrWhiteSpace(val);
    }

    private static readonly Dictionary<string, Dictionary<string, string>> Table = new(StringComparer.Ordinal)
    {
        [LangEnglish] = new(StringComparer.Ordinal)
        {
            // Pairing sheet (Task 27 §6)
            ["pairing.title"] = "Add {0}?",
            ["pairing.instruction"] = "Check that both screens show the same code.",
            ["pairing.question"] = "Same on both screens?",
            ["pairing.just_once"] = "Just This Once",
            ["pairing.save_device"] = "Save Device",
            ["pairing.add_my_devices"] = "Add to My Devices",
            ["pairing.own_device"] = "This is my own device",
            ["pairing.own_device_desc"] = "Adds it to My Devices: your devices share clipboard, files and more, and learn about each other.",
            ["pairing.once_hint"] = "Just This Once lets it in for this visit only. Nothing is saved.",
            ["pairing.soft_cap_warning"] = "You already have {0} devices in My Devices. Are all of them yours?",
            ["pairing.downgraded_saved"] = "Saved. The other person did not add it to My Devices.",
            ["pairing.downgraded_once"] = "Connecting just this once. The other person did not add it to My Devices.",
            ["pairing.added_mine"] = "Added. {0} is now in My Devices.",
            ["pairing.added_saved"] = "Saved. {0} is now in Saved devices.",
            ["pairing.added_once"] = "Connecting to {0} just this once. It is not saved.",
            ["pairing.save_this_device"] = "Save this device",
            ["pairing.is_yours"] = "Is {0} your own device?",
            ["pairing.is_yours_hint"] = "Your own devices share clipboard, files and more.",
            ["pairing.yes_mine"] = "Yes, it's mine",
            ["pairing.no_save"] = "No, save it",
            ["pairing.once_visit"] = "Just this visit",
            ["pairing.codes_differ"] = "The codes don't match",

            // Devices & tiers (Task 27 §6)
            ["devices.my_devices"] = "My Devices",
            ["devices.saved"] = "Saved",
            ["devices.nearby"] = "Nearby",
            ["devices.ask_each_time"] = "Ask me each time",
            ["devices.clipboard"] = "Clipboard",
            ["devices.files"] = "Files",
            ["devices.make_mine"] = "Make it my device",
            ["devices.wake"] = "Wake",
            ["devices.waking"] = "Waking {0}… It can take up to 30 seconds.",
            ["devices.wake_unknown"] = "{0} hasn't shared how to wake it yet. Connect once while it's awake, then try again.",
            ["devices.wake_failed"] = "Couldn't send the wake signal to {0}.",
            ["devices.wake_timeout"] = "{0} didn't wake up. Waking works best when it's on Ethernet, or with an Apple TV or HomePod nearby for a Mac.",
            ["devices.rename"] = "Rename…",
            ["devices.rename_title"] = "Local nickname",
            ["devices.rename_hint"] = "Only shown on this device. Leave blank to use the device's own name.",
            ["devices.remove"] = "Remove",
            ["devices.remove_mine_hint"] = "Removes it from all your devices",
            ["devices.remove_mine_confirm"] = "Remove {0} from My Devices? This removes it from all your devices.",
            ["devices.stale_banner"] = "Not seen in 90 days: {0}. Still yours?",
            ["devices.keep"] = "Keep",

            // Settings & Help (Task 28 §4.3)
            ["settings.device_name"] = "Device name",
            ["settings.device_name_hint"] = "Other devices see this name when you connect or pair.",
            ["settings.save"] = "Save",
            ["settings.name_saved"] = "Saved. Connected devices will see the new name.",
            ["settings.role"] = "Role on this PC",
            ["settings.language"] = "Language",
            ["devices.not_sharing"] = "{0} isn't sharing right now. Turn on sharing on {0} to connect.",
            ["session.sharing_off"] = "Sharing is off on the other device. Turn on sharing there to connect.",
            ["settings.show_tour"] = "Show the welcome tour again",
            ["settings.get_to_know"] = "Get to know Oyna",

            // Onboarding steps matching docs/onboarding/steps.json IDs
            ["onboarding.step.welcome.title"] = "Welcome to Oyna",
            ["onboarding.step.welcome.body"] = "Oyna connects your screens, mouse, clipboard and files across all your devices.",
            ["onboarding.step.name.title"] = "Name this device",
            ["onboarding.step.name.body"] = "Choose a friendly name other devices will see.",
            ["onboarding.step.name.required"] = "Please enter a name for this device.",
            ["onboarding.step.name.preview"] = "Appears on other devices as",
            ["onboarding.step.role.title"] = "What will you do here?",
            ["onboarding.step.role.body"] = "You can change this later in Settings.",
            ["onboarding.step.role.share"] = "Share this screen",
            ["onboarding.step.role.share_desc"] = "Let your other devices view or control this PC.",
            ["onboarding.step.role.view"] = "View other screens",
            ["onboarding.step.role.view_desc"] = "Open and control your other devices from this PC.",
            ["onboarding.step.role.both"] = "Both",
            ["onboarding.step.role.both_desc"] = "Share this PC and open your other devices.",
            ["onboarding.step.connections.title"] = "Three ways to connect",
            ["onboarding.step.connections.body"] = "Pick the right level of access each time you pair.",
            ["onboarding.step.connections.once_desc"] = "A quick visit. Nothing is saved.",
            ["onboarding.step.connections.saved_desc"] = "A device you use often, like a work PC or a friend's laptop.",
            ["onboarding.step.connections.mine_desc"] = "Only your own devices. They share clipboard, files and more.",
            ["onboarding.step.permissions.title"] = "Permissions",
            ["onboarding.step.permissions.body"] = "Oyna uses your local network so devices can find each other.",
            ["onboarding.step.permissions.network_title"] = "Private network & firewall",
            ["onboarding.step.permissions.network_reason"] = "Allow Oyna on your private Wi-Fi or local network so nearby devices can connect.",
            ["onboarding.step.permissions.network_action"] = "Allow in Firewall",
            ["onboarding.step.permissions.network_allowed"] = "Allowed",
            ["onboarding.step.permissions.host_note"] = "Sharing this PC uses Windows screen capture and requires no extra permissions.",
            ["onboarding.step.permissions.banner"] = "Your network looks restricted or public. Switch to a Private network in Windows Settings if devices cannot find this PC.",
            ["onboarding.step.pair_first.title"] = "Pair your first device",
            ["onboarding.step.pair_first.body"] = "Open Oyna on another device on the same Wi-Fi, then click Find nearby or scan a code.",
            ["onboarding.step.pair_first.find_nearby"] = "Find nearby",
            ["onboarding.back"] = "Back",
            ["onboarding.continue"] = "Continue",
            ["onboarding.skip"] = "Skip",
            ["onboarding.finish"] = "Finish",

            // Get to know Oyna & What's new / hints (Task 28 §4.3)
            ["know.title"] = "Get to know Oyna",
            ["know.connections_title"] = "Connection types",
            ["know.connections_body"] = "Just This Once lets someone in for one session without saving anything. Saved remembers a friend's or work device one-to-one with per-device switches. My Devices links only your own devices so they share clipboard, files, and introductions.",
            ["know.drop_title"] = "File sharing (Drop)",
            ["know.drop_body"] = "Drag files into a session window to send them directly over your encrypted peer-to-peer connection.",
            ["know.clipboard_title"] = "Clipboard",
            ["know.clipboard_body"] = "My Devices share clipboard automatically. For Saved devices, clipboard is off by default and can be enabled per device.",
            ["know.privacy_title"] = "Private and peer-to-peer",
            ["know.privacy_body"] = "Oyna connects directly between your devices with no cloud account and no data collection.",
            ["whatsnew.drop.title"] = "New in Oyna: Device tiers & friendly names",
            ["whatsnew.drop.body"] = "Organize connections into My Devices and Saved, set local nicknames, and pick a friendly device name.",
            ["hint.connections"] = "Tip: Click any Nearby device to compare codes and save it or add it to My Devices.",

            // Console Experience (5 Design Skills)
            ["quality.connecting"] = "Connecting…",
            ["quality.sharp"] = "Sharp",
            ["quality.adjusting"] = "Adjusting for Wi-Fi",
            ["quality.reconnecting"] = "Reconnecting…",
            ["quality.paused"] = "Paused",
            ["quality.disconnected"] = "Disconnected",
            ["devices.search_placeholder"] = "Filter devices or actions (Ctrl+K)…",
            ["devices.qr_pair"] = "Pair with QR code",
            ["devices.qr_pair_title"] = "Pair your phone or tablet",
            ["devices.qr_pair_body"] = "Open Oyna on your phone or tablet and scan this QR code, or pick this PC from Nearby within two minutes.",
            ["devices.send_files"] = "Send files…",
            ["devices.tier_mine"] = "My device",
            ["devices.tier_saved"] = "Saved",
            ["devices.tier_nearby"] = "Nearby",
            ["devices.filter_empty"] = "No devices match \"{0}\".",
            ["session.send_files"] = "Send files…",
            ["session.details_toggle"] = "Details",
            ["session.auto_hide"] = "Auto-hide bar",
            ["session.unreachable"] = "{0} isn't reachable right now. Oyna will reconnect when it's back.",
            ["session.clipboard_synced"] = "Clipboard synced",
        },

        [LangUzbek] = new(StringComparer.Ordinal)
        {
            ["pairing.title"] = "{0} qo'shilsinmi?",
            ["pairing.instruction"] = "Ikkala ekranda ham bir xil kod ko'rinayotganini tekshiring.",
            ["pairing.question"] = "Ikkala ekranda bir xilmi?",
            ["pairing.just_once"] = "Faqat shu safar",
            ["pairing.save_device"] = "Qurilmani saqlash",
            ["pairing.add_my_devices"] = "Mening qurilmalarimga qo'shish",
            ["pairing.own_device"] = "Bu mening shaxsiy qurilmam",
            ["pairing.own_device_desc"] = "Mening qurilmalarimga qo'shadi: qurilmalaringiz bufer, fayllar va boshqa imkoniyatlarni baham ko'radi hamda bir-birini taniydi.",
            ["pairing.once_hint"] = "Faqat shu safar — faqat ushbu ulanish uchun ruxsat beradi. Hech narsa saqlanmaydi.",
            ["pairing.soft_cap_warning"] = "Mening qurilmalarim ro'yxatida allaqachon {0} ta qurilma bor. Ularning barchasi siznikimi?",
            ["pairing.downgraded_saved"] = "Saqlandi. Ikkinchi tomon uni Mening qurilmalarimga qo'shmadi.",
            ["pairing.downgraded_once"] = "Faqat shu safar ulandi. Ikkinchi tomon uni Mening qurilmalarimga qo'shmadi.",
            ["pairing.added_mine"] = "Qo'shildi. {0} endi Mening qurilmalarim ro'yxatida.",
            ["pairing.added_saved"] = "Saqlandi. {0} endi Saqlangan qurilmalarda.",
            ["pairing.added_once"] = "{0} bilan faqat shu safar ulanilmoqda. U saqlanmaydi.",
            ["pairing.save_this_device"] = "Ushbu qurilmani saqlash",
            ["pairing.is_yours"] = "{0} sizning shaxsiy qurilmangizmi?",
            ["pairing.is_yours_hint"] = "Shaxsiy qurilmalaringiz bufer, fayllar va boshqalarni ulashadi.",
            ["pairing.yes_mine"] = "Ha, meniki",
            ["pairing.no_save"] = "Yo'q, saqlash",
            ["pairing.once_visit"] = "Faqat shu safar",
            ["pairing.codes_differ"] = "Kodlar mos emas",

            ["devices.my_devices"] = "Mening qurilmalarim",
            ["devices.saved"] = "Saqlangan",
            ["devices.nearby"] = "Yaqin atrofda",
            ["devices.ask_each_time"] = "Har safar so'rash",
            ["devices.clipboard"] = "Bufer",
            ["devices.files"] = "Fayllar",
            ["devices.make_mine"] = "Mening qurilmam qilish",
            ["devices.wake"] = "Uyg'otish",
            ["devices.waking"] = "{0} uyg'otilmoqda… Bu 30 soniyagacha davom etishi mumkin.",
            ["devices.wake_unknown"] = "{0} hali qanday uyg'otilishini aytmagan. U uyg'oqligida bir marta ulaning va qayta urinib ko'ring.",
            ["devices.wake_failed"] = "{0} ga uyg'otish signalini yuborib bo'lmadi.",
            ["devices.wake_timeout"] = "{0} uyg'onmadi. Uyg'otish Ethernet orqali yoki Mac uchun yaqinda Apple TV yoki HomePod bo'lsa yaxshiroq ishlaydi.",
            ["devices.rename"] = "Nomlash…",
            ["devices.rename_title"] = "Mahalliy laqab",
            ["devices.rename_hint"] = "Faqat shu qurilmada ko'rinadi. Asl nomidan foydalanish uchun bo'sh qoldiring.",
            ["devices.remove"] = "O'chirish",
            ["devices.remove_mine_hint"] = "Uni barcha qurilmalaringizdan o'chiradi",
            ["devices.remove_mine_confirm"] = "{0} Mening qurilmalarimdan o'chirilsinmi? Bu uni barcha qurilmalaringizdan o'chiradi.",
            ["devices.stale_banner"] = "90 kundan beri ko'rinmadi: {0}. Hali ham siznikimi?",
            ["devices.keep"] = "Saqlab qolish",

            ["settings.device_name"] = "Qurilma nomi",
            ["settings.device_name_hint"] = "Ulanganda boshqa qurilmalar ushbu nomni ko'radi.",
            ["settings.save"] = "Saqlash",
            ["settings.name_saved"] = "Saqlandi. Ulangan qurilmalar yangi nomni ko'radi.",
            ["settings.role"] = "Ushbu kompyuter vazifasi",
            ["settings.language"] = "Til",
            ["devices.not_sharing"] = "{0} hozir ekran ulashmayapti. Ulanish uchun {0} qurilmasida ulashishni yoqing.",
            ["session.sharing_off"] = "Boshqa qurilmada ulashish o'chirilgan. Ulanish uchun u yerda ulashishni yoqing.",
            ["settings.show_tour"] = "Tanishuvni qayta ko'rsatish",
            ["settings.get_to_know"] = "Oyna bilan tanishing",

            ["onboarding.step.welcome.title"] = "Oyna'ga xush kelibsiz",
            ["onboarding.step.welcome.body"] = "Oyna barcha qurilmalaringiz o'rtasida ekran, sichqoncha, bufer va fayllarni bog'laydi.",
            ["onboarding.step.name.title"] = "Ushbu qurilmani nomlang",
            ["onboarding.step.name.body"] = "Boshqa qurilmalar ko'radigan tushunarli nom tanlang.",
            ["onboarding.step.name.required"] = "Iltimos, qurilma uchun nom kiriting.",
            ["onboarding.step.name.preview"] = "Boshqa qurilmalarda shunday ko'rinadi",
            ["onboarding.step.role.title"] = "Bu yerda nima qilasiz?",
            ["onboarding.step.role.body"] = "Buni keyinroq Sozlamalarda o'zgartirishingiz mumkin.",
            ["onboarding.step.role.share"] = "Ushbu ekranni ulashish",
            ["onboarding.step.role.share_desc"] = "Boshqa qurilmalaringizga ushbu kompyuterni ko'rish yoki boshqarish imkonini bering.",
            ["onboarding.step.role.view"] = "Boshqa ekranlarni ko'rish",
            ["onboarding.step.role.view_desc"] = "Ushbu kompyuterdan boshqa qurilmalaringizni oching va boshqaring.",
            ["onboarding.step.role.both"] = "Ikkalasi ham",
            ["onboarding.step.role.both_desc"] = "Ushbu kompyuterni ulashing va boshqa qurilmalarni oching.",
            ["onboarding.step.connections.title"] = "Ulanishning uch usuli",
            ["onboarding.step.connections.body"] = "Har safar bog'laganda kerakli ruxsat darajasini tanlang.",
            ["onboarding.step.connections.once_desc"] = "Qisqa tashrif. Hech narsa saqlanmaydi.",
            ["onboarding.step.connections.saved_desc"] = "Tez-tez ishlatadigan qurilma, masalan ish kompyuteri yoki do'stning noutbuki.",
            ["onboarding.step.connections.mine_desc"] = "Faqat o'zingizning qurilmalaringiz. Ular bufer, fayllar va boshqalarni baham ko'radi.",
            ["onboarding.step.permissions.title"] = "Ruxsatlar",
            ["onboarding.step.permissions.body"] = "Oyna qurilmalar bir-birini topishi uchun mahalliy tarmoqdan foydalanadi.",
            ["onboarding.step.permissions.network_title"] = "Shaxsiy tarmoq va brandmauer",
            ["onboarding.step.permissions.network_reason"] = "Yaqindagi qurilmalar ulanishi uchun shaxsiy Wi-Fi yoki mahalliy tarmoqda Oyna'ga ruxsat bering.",
            ["onboarding.step.permissions.network_action"] = "Brandmauerda ruxsat berish",
            ["onboarding.step.permissions.network_allowed"] = "Ruxsat berilgan",
            ["onboarding.step.permissions.host_note"] = "Ushbu kompyuterni ulashish Windows ekran yozuvidan foydalanadi va qo'shimcha ruxsat talab qilmaydi.",
            ["onboarding.step.permissions.banner"] = "Tarmog'ingiz cheklangan yoki ommaviy ko'rinadi. Agar qurilmalar ushbu kompyuterni topa olmasa, Windows Sozlamalarida Shaxsiy tarmoqqa o'ting.",
            ["onboarding.step.pair_first.title"] = "Birinchi qurilmangizni bog'lang",
            ["onboarding.step.pair_first.body"] = "Bir xil Wi-Fi tarmog'idagi boshqa qurilmada Oyna'ni oching, so'ng Yaqinidan qidirish tugmasini bosing.",
            ["onboarding.step.pair_first.find_nearby"] = "Yaqinidan qidirish",
            ["onboarding.back"] = "Orqaga",
            ["onboarding.continue"] = "Davom etish",
            ["onboarding.skip"] = "O'tkazib yuborish",
            ["onboarding.finish"] = "Tugatish",

            ["know.title"] = "Oyna bilan tanishing",
            ["know.connections_title"] = "Ulanish turlari",
            ["know.connections_body"] = "Faqat shu safar — hech narsani saqlamasdan bir seansga ruxsat beradi. Saqlangan — do'st yoki ish qurilmasini alohida sozlamalar bilan yodda tutadi. Mening qurilmalarim — faqat o'z qurilmalaringizni bog'lab, bufer va fayllarni ulashadi.",
            ["know.drop_title"] = "Fayl almashish (Drop)",
            ["know.drop_body"] = "Fayllarni shifrlangan to'g'ridan-to'g'ri ulanish orqali yuborish uchun ularni seans oynasiga tashlang.",
            ["know.clipboard_title"] = "Bufer",
            ["know.clipboard_body"] = "Mening qurilmalarim buferni avtomatik ulashadi. Saqlangan qurilmalarda bufer sukut bo'yicha o'chirilgan.",
            ["know.privacy_title"] = "Maxfiy va to'g'ridan-to'g'ri",
            ["know.privacy_body"] = "Oyna bulutli hisobsiz va ma'lumot yig'masdan qurilmalaringizni to'g'ridan-to'g'ri bog'laydi.",
            ["whatsnew.drop.title"] = "Oyna'dagi yangilik: Qurilma darajalari va tushunarli nomlar",
            ["whatsnew.drop.body"] = "Qurilmalarni Mening qurilmalarim va Saqlangan qismlariga ajrating, mahalliy laqablar qo'ying va qulay nom tanlang.",
            ["hint.connections"] = "Maslahat: Kodlarni solishtirish va saqlash uchun Yaqin atrofdagi istalgan qurilmani bosing.",

            ["quality.connecting"] = "Ulanmoqda…",
            ["quality.sharp"] = "Tiniq",
            ["quality.adjusting"] = "Wi-Fi ga moslashmoqda",
            ["quality.reconnecting"] = "Qayta ulanmoqda…",
            ["quality.paused"] = "To'xtatildi",
            ["quality.disconnected"] = "Uzildi",
            ["devices.search_placeholder"] = "Qurilmalarni qidirish (Ctrl+K)…",
            ["devices.qr_pair"] = "QR kod bilan bog'lash",
            ["devices.qr_pair_title"] = "Telefon yoki planshetni bog'lang",
            ["devices.qr_pair_body"] = "Telefon yoki planshetda Oyna'ni ochib ushbu QR kodni skanerlang yoki 2 daqiqa ichida Yaqinidan ushbu kompyuterni tanlang.",
            ["devices.send_files"] = "Fayl yuborish…",
            ["devices.tier_mine"] = "Mening qurilmam",
            ["devices.tier_saved"] = "Saqlangan",
            ["devices.tier_nearby"] = "Yaqin atrofda",
            ["devices.filter_empty"] = "\"{0}\" bo'yicha qurilma topilmadi.",
            ["session.send_files"] = "Fayl yuborish…",
            ["session.details_toggle"] = "Tafsilotlar",
            ["session.auto_hide"] = "Panelni yashirish",
            ["session.unreachable"] = "{0} hozircha ulanmayapti. Qayta paydo bo'lganda Oyna o'zi ulanadi.",
            ["session.clipboard_synced"] = "Bufer sinxronlandi",
        },

        [LangRussian] = new(StringComparer.Ordinal)
        {
            ["pairing.title"] = "Добавить {0}?",
            ["pairing.instruction"] = "Убедитесь, что на обоих экранах показан одинаковый код.",
            ["pairing.question"] = "На обоих экранах совпадает?",
            ["pairing.just_once"] = "Только в этот раз",
            ["pairing.save_device"] = "Сохранить устройство",
            ["pairing.add_my_devices"] = "Добавить в Мои устройства",
            ["pairing.own_device"] = "Это моё собственное устройство",
            ["pairing.own_device_desc"] = "Добавит в Мои устройства: ваши устройства делятся буфером обмена, файлами и узнают друг о друге.",
            ["pairing.once_hint"] = "«Только в этот раз» даёт доступ только на этот сеанс. Ничего не сохраняется.",
            ["pairing.soft_cap_warning"] = "В «Моих устройствах» уже {0} устройств. Все ли они ваши?",
            ["pairing.downgraded_saved"] = "Сохранено. Собеседник не добавил устройство в Мои устройства.",
            ["pairing.downgraded_once"] = "Подключение только на этот раз. Собеседник не добавил устройство в Мои устройства.",
            ["pairing.added_mine"] = "Добавлено. {0} теперь в Моих устройствах.",
            ["pairing.added_saved"] = "Сохранено. {0} теперь в Сохранённых устройствах.",
            ["pairing.added_once"] = "Подключение к {0} только в этот раз. Устройство не сохранено.",
            ["pairing.save_this_device"] = "Сохранить это устройство",
            ["pairing.is_yours"] = "{0} — ваше собственное устройство?",
            ["pairing.is_yours_hint"] = "Ваши устройства делятся буфером обмена, файлами и не только.",
            ["pairing.yes_mine"] = "Да, моё",
            ["pairing.no_save"] = "Нет, сохранить",
            ["pairing.once_visit"] = "Только в этот раз",
            ["pairing.codes_differ"] = "Коды не совпадают",

            ["devices.my_devices"] = "Мои устройства",
            ["devices.saved"] = "Сохранённые",
            ["devices.nearby"] = "Рядом",
            ["devices.ask_each_time"] = "Спрашивать каждый раз",
            ["devices.clipboard"] = "Буфер обмена",
            ["devices.files"] = "Файлы",
            ["devices.make_mine"] = "Сделать моим устройством",
            ["devices.wake"] = "Разбудить",
            ["devices.waking"] = "Будим {0}… Это может занять до 30 секунд.",
            ["devices.wake_unknown"] = "{0} ещё не сообщило, как его разбудить. Подключитесь к нему, пока оно не спит, и попробуйте снова.",
            ["devices.wake_failed"] = "Не удалось отправить сигнал пробуждения на {0}.",
            ["devices.wake_timeout"] = "{0} не проснулось. Пробуждение лучше работает по Ethernet, а для Mac — рядом с Apple TV или HomePod.",
            ["devices.rename"] = "Переименовать…",
            ["devices.rename_title"] = "Локальное имя",
            ["devices.rename_hint"] = "Видно только на этом устройстве. Оставьте пустым, чтобы использовать исходное имя.",
            ["devices.remove"] = "Удалить",
            ["devices.remove_mine_hint"] = "Удаляет устройство со всех ваших устройств",
            ["devices.remove_mine_confirm"] = "Удалить {0} из Моих устройств? Оно будет удалено со всех ваших устройств.",
            ["devices.stale_banner"] = "Не появлялось 90 дней: {0}. Всё ещё ваше?",
            ["devices.keep"] = "Оставить",

            ["settings.device_name"] = "Имя устройства",
            ["settings.device_name_hint"] = "Другие устройства видят это имя при подключении.",
            ["settings.save"] = "Сохранить",
            ["settings.name_saved"] = "Сохранено. Подключённые устройства увидят новое имя.",
            ["settings.role"] = "Режим этого ПК",
            ["settings.language"] = "Язык",
            ["devices.not_sharing"] = "{0} сейчас не делится экраном. Включите общий доступ на {0} для подключения.",
            ["session.sharing_off"] = "На другом устройстве выключен общий доступ. Включите его там для подключения.",
            ["settings.show_tour"] = "Показать знакомство снова",
            ["settings.get_to_know"] = "Познакомьтесь с Oyna",

            ["onboarding.step.welcome.title"] = "Добро пожаловать в Oyna",
            ["onboarding.step.welcome.body"] = "Oyna объединяет экраны, мышь, буфер обмена и файлы между всеми вашими устройствами.",
            ["onboarding.step.name.title"] = "Назовите это устройство",
            ["onboarding.step.name.body"] = "Выберите понятное имя, которое увидят другие устройства.",
            ["onboarding.step.name.required"] = "Пожалуйста, введите имя для этого устройства.",
            ["onboarding.step.name.preview"] = "Будет отображаться как",
            ["onboarding.step.role.title"] = "Что вы будете делать здесь?",
            ["onboarding.step.role.body"] = "Это можно изменить позже в Настройках.",
            ["onboarding.step.role.share"] = "Показывать этот экран",
            ["onboarding.step.role.share_desc"] = "Позвольте другим вашим устройствам видеть этот ПК и управлять им.",
            ["onboarding.step.role.view"] = "Смотреть другие экраны",
            ["onboarding.step.role.view_desc"] = "Открывайте другие устройства и управляйте ими с этого ПК.",
            ["onboarding.step.role.both"] = "И то, и другое",
            ["onboarding.step.role.both_desc"] = "Показывать этот ПК и открывать другие устройства.",
            ["onboarding.step.connections.title"] = "Три способа подключения",
            ["onboarding.step.connections.body"] = "Выбирайте нужный уровень доступа при каждом подключении.",
            ["onboarding.step.connections.once_desc"] = "Разовый визит. Ничего не сохраняется.",
            ["onboarding.step.connections.saved_desc"] = "Устройство, которым вы пользуетесь часто, например рабочий ПК или ноутбук друга.",
            ["onboarding.step.connections.mine_desc"] = "Только ваши собственные устройства. Они делятся буфером обмена, файлами и многим другим.",
            ["onboarding.step.permissions.title"] = "Разрешения",
            ["onboarding.step.permissions.body"] = "Oyna использует локальную сеть, чтобы устройства находили друг друга.",
            ["onboarding.step.permissions.network_title"] = "Частная сеть и брандмауэр",
            ["onboarding.step.permissions.network_reason"] = "Разрешите Oyna работу в частной сети Wi-Fi, чтобы устройства рядом могли подключаться.",
            ["onboarding.step.permissions.network_action"] = "Разрешить в брандмауэре",
            ["onboarding.step.permissions.network_allowed"] = "Разрешено",
            ["onboarding.step.permissions.host_note"] = "Для показа экрана используется захват экрана Windows, дополнительные разрешения не нужны.",
            ["onboarding.step.permissions.banner"] = "Сеть настроена как общедоступная или ограничена. Переключите профиль сети на «Частная» в параметрах Windows.",
            ["onboarding.step.pair_first.title"] = "Подключите первое устройство",
            ["onboarding.step.pair_first.body"] = "Откройте Oyna на другом устройстве в той же сети Wi-Fi и нажмите «Найти рядом».",
            ["onboarding.step.pair_first.find_nearby"] = "Найти рядом",
            ["onboarding.back"] = "Назад",
            ["onboarding.continue"] = "Продолжить",
            ["onboarding.skip"] = "Пропустить",
            ["onboarding.finish"] = "Готово",

            ["know.title"] = "Познакомьтесь с Oyna",
            ["know.connections_title"] = "Типы подключений",
            ["know.connections_body"] = "«Только в этот раз» пускает на один сеанс без сохранения. «Сохранённые» запоминает устройство один-на-один с отдельными переключателями. «Мои устройства» объединяет только ваши устройства для общего буфера и файлов.",
            ["know.drop_title"] = "Передача файлов (Drop)",
            ["know.drop_body"] = "Перетащите файлы в окно сеанса, чтобы отправить их напрямую по зашифрованному соединению.",
            ["know.clipboard_title"] = "Буфер обмена",
            ["know.clipboard_body"] = "Мои устройства делятся буфером автоматически. Для Сохранённых буфер по умолчанию выключен.",
            ["know.privacy_title"] = "Приватно и напрямую",
            ["know.privacy_body"] = "Oyna соединяет устройства напрямую без облачных аккаунтов и сбора данных.",
            ["whatsnew.drop.title"] = "Новое в Oyna: уровни устройств и понятные имена",
            ["whatsnew.drop.body"] = "Разделяйте устройства на Мои и Сохранённые, задавайте локальные имена и выбирайте понятное имя ПК.",
            ["hint.connections"] = "Совет: нажмите на устройство в разделе «Рядом», чтобы сверить коды и сохранить его.",

            ["quality.connecting"] = "Подключение…",
            ["quality.sharp"] = "Чётко",
            ["quality.adjusting"] = "Подстройка под Wi-Fi",
            ["quality.reconnecting"] = "Переподключение…",
            ["quality.paused"] = "Пауза",
            ["quality.disconnected"] = "Отключено",
            ["devices.search_placeholder"] = "Поиск устройств (Ctrl+K)…",
            ["devices.qr_pair"] = "Подключить по QR-коду",
            ["devices.qr_pair_title"] = "Подключите телефон или планшет",
            ["devices.qr_pair_body"] = "Откройте Oyna на телефоне или планшете и отсканируйте этот QR-код или выберите этот ПК в разделе «Рядом» в течение двух минут.",
            ["devices.send_files"] = "Отправить файлы…",
            ["devices.tier_mine"] = "Моё устройство",
            ["devices.tier_saved"] = "Сохранённое",
            ["devices.tier_nearby"] = "Рядом",
            ["devices.filter_empty"] = "Нет устройств по запросу «{0}».",
            ["session.send_files"] = "Отправить файлы…",
            ["session.details_toggle"] = "Детали",
            ["session.auto_hide"] = "Скрывать панель",
            ["session.unreachable"] = "Устройство «{0}» сейчас недоступно. Oyna переподключится, когда оно вернётся.",
            ["session.clipboard_synced"] = "Буфер обмена синхронизирован",
        },
    };
}
