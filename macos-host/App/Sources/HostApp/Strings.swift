import Foundation

enum AppLanguage {
    private static let key = "oyna.language"

    static var current: String {
        get { UserDefaults.standard.string(forKey: key) ?? "" }
        set {
            if newValue.isEmpty {
                UserDefaults.standard.removeObject(forKey: key)
                UserDefaults.standard.removeObject(forKey: "AppleLanguages")
            } else {
                UserDefaults.standard.set(newValue, forKey: key)
                UserDefaults.standard.set([newValue], forKey: "AppleLanguages")
            }
        }
    }
}

/// Looks up a user-facing string in `Resources/<lang>.lproj/Localizable.strings`,
/// falling back to the built-in English, Uzbek (Latin), and Russian tables so
/// every onboarding step and Task 27/28 UI string works even when unbundled.
func L(_ key: String, _ value: String) -> String {
    let sentinel = "__OYNA_MISSING__"
    let override = AppLanguage.current
    if !override.isEmpty,
       let path = Bundle.main.path(forResource: override, ofType: "lproj"),
       let bundle = Bundle(path: path) {
        let localized = bundle.localizedString(forKey: key, value: sentinel, table: nil)
        if localized != sentinel {
            return localized
        }
    }
    if override.isEmpty {
        let bundled = Bundle.main.localizedString(forKey: key, value: sentinel, table: nil)
        if bundled != sentinel {
            return bundled
        }
    }
    return LocalizationTables.lookup(key: key, fallback: value)
}

/// `L` for a string that carries `String(format:)` arguments.
func LF(_ key: String, _ value: String, _ arguments: CVarArg...) -> String {
    String(format: L(key, value), arguments: arguments)
}

private enum LocalizationTables {
    static func lookup(key: String, fallback: String) -> String {
        let lang = preferredLanguageCode()
        if let hit = tables[lang]?[key] {
            return hit
        }
        return tables["en"]?[key] ?? fallback
    }

    private static func preferredLanguageCode() -> String {
        let override = AppLanguage.current
        if !override.isEmpty {
            return override
        }
        let candidates = Bundle.main.preferredLocalizations + Locale.preferredLanguages
        for tag in candidates {
            let code = tag.lowercased().split(whereSeparator: { $0 == "-" || $0 == "_" }).first.map(String.init) ?? ""
            if code == "uz" || code == "ru" || code == "es" || code == "en" {
                return code
            }
        }
        return "en"
    }

    static let tables: [String: [String: String]] = [
        "en": en,
        "uz": uz,
        "ru": ru,
        "es": es,
    ]

    private static let en: [String: String] = [
        // Onboarding steps (docs/onboarding/steps.json)
        "onboarding.step.welcome": "Welcome to Oyna",
        "onboarding.step.name": "Name this device",
        "onboarding.step.connections": "Three ways to connect",
        "onboarding.step.permissions": "Permissions",
        "onboarding.step.pair_first": "Pair your first device",

        "onboarding.window_title": "Welcome to Oyna",
        "onboarding.welcome_body": "Oyna connects your screens, mouse, clipboard and files across all your devices.",
        "onboarding.continue": "Continue",
        "onboarding.back": "Back",
        "onboarding.skip": "Skip for now",
        "onboarding.name_body": "Other devices see this name when you connect or pair.",
        "onboarding.name_placeholder": "Mac name",
        "onboarding.name_preview_platform": "Mac",
        "onboarding.connections_body": "Choose how much each device shares when you pair.",
        "onboarding.conn_once_title": "Just This Once",
        "onboarding.conn_once_desc": "A quick visit. Nothing is saved.",
        "onboarding.conn_saved_title": "Saved",
        "onboarding.conn_saved_desc": "A device you use often, like a work PC or a friend's laptop.",
        "onboarding.conn_mine_title": "My Devices",
        "onboarding.conn_mine_desc": "Only your own devices. They share clipboard, files and more.",
        "onboarding.permissions_body": "macOS asks you to allow two things. Oyna uses them only while one of your devices has this Mac open.",
        "onboarding.permissions_later": "Missing permissions won't block setup — you can grant them later from the banner on the Devices screen.",
        "onboarding.local_network": "Local Network",
        "onboarding.local_network_reason": "Finds and connects to devices on your Wi-Fi.",
        "onboarding.pair_first_body": "Open Oyna on another device on the same Wi-Fi, then choose it from Nearby or show this Mac's pairing code.",
        "onboarding.find_nearby": "Find nearby devices",
        "onboarding.show_pairing_code": "Show this Mac's pairing code / QR",

        // Pairing & tiers (task 27)
        "pair_sheet.title": "Add %@?",
        "pair_sheet.instructions": "Check that both screens show the same code.",
        "pair_sheet.question": "Do the codes match?",
        "pair_sheet.no": "No",
        "pair_sheet.once": "Just This Once",
        "pair_sheet.save": "Save Device",
        "pair_sheet.add_mine": "Add to My Devices",
        "pair_sheet.mine_checkbox": "This is my own device",
        "pair_sheet.is_yours": "Is %@ your own device?",
        "pair_sheet.is_yours_hint": "Your own devices share clipboard, files and more.",
        "pair_sheet.yes_mine": "Yes, it's mine",
        "pair_sheet.no_save": "No, save it",
        "pair_sheet.once_visit": "Just this visit",
        "pair_sheet.codes_differ": "The codes don't match",
        "pair_sheet.mine_hint": "Adds it to My Devices: your devices share clipboard, files and more, and learn about each other.",
        "pair_sheet.soft_cap_warning": "You already have %d devices in My Devices. Are all of them yours?",
        "pair_sheet.mismatch_notice": "Saved. The other person did not add it to My Devices.",
        "pair_sheet.once_hint": "Just This Once lets it in for this visit only. Nothing is saved.",
        "pair_sheet.type_instead": "Can't see the other screen? Type its code",
        "pair_sheet.use_code": "Use This Code",
        "visitor.save_title": "Save %@?",
        "visitor.save_body": "Save this device so it can connect again without comparing a code. It is stored in Saved, not My Devices.",
        "visitor.save_button": "Save this device",

        // Devices & management
        "devices.section_mine": "My Devices",
        "devices.section_saved": "Saved",
        "devices.nearby": "Nearby",
        "devices.stale_banner": "Not seen in 90 days: %@. Still yours?",
        "devices.stale_keep": "Keep",
        "devices.ask_each_time": "Ask me each time",
        "devices.clipboard": "Clipboard",
        "devices.files": "Files",
        "devices.make_mine": "Make it my device",
        "devices.rename": "Rename…",
        "devices.rename_title": "Rename on this device only",
        "devices.rename_subtitle": "Original name: %@",
        "devices.rename_placeholder": "Nickname (leave blank to use original)",
        "devices.rename_reset": "Use Original",
        "devices.remove": "Remove",
        "devices.remove_title": "Remove %@?",
        "devices.remove_mine_message": "Removes it from all your devices.",
        "devices.remove_saved_message": "It will have to pair again before it can see this Mac.",
        "devices.manage": "Access…",
        "devices.saved_options": "Permissions & consent",
        "devices.permissions_banner_title": "Permissions needed to share this Mac",
        "devices.permissions_banner_action": "Review Permissions…",

        // Settings & Help (task 28)
        "settings.language": "Language",
        "language.system": "System default",
        "card.not_sharing": "%@ isn't sharing right now. Turn on sharing there to connect.",
        "card.waking": "Waking…",
        "card.asleep": "Asleep · Click to wake",
        "card.last_used_today": "Last used today",
        "handoff.not_paired": "That device isn't paired with this Mac yet. Add it here first.",
        "handoff.not_paired_named": "%@ isn't paired with this Mac yet. Add it here first.",
        "card.last_used_yesterday": "Last used yesterday",
        "card.last_used_days": "Last used %d days ago",
        "card.last_used_date": "Last used %@",
        "card.menu_wake": "Wake",
        "card.wake_failed": "Couldn't send the wake signal to %@.",
        "card.wake_timeout": "%@ didn't wake up. Waking works best on Ethernet, or with an Apple TV or HomePod nearby.",
        "settings.device_name": "Device name",
        "settings.device_name_saved": "Saved",
        "settings.replay_onboarding": "Show the welcome tour again",
        "settings.get_to_know": "Get to know Oyna",
        "help.get_to_know_title": "Get to know Oyna",
        "help.connections_body": "Just This Once connects for one visit without saving anything. Saved remembers a single pair with per-device Clipboard, Files, and Ask-each-time switches. My Devices connects your own devices so they recognize each other across your group.",
        "help.drop_title": "Sending files (Drop)",
        "help.drop_body": "Drag and drop files onto any open device window, or choose Send Files from the menu. Received files are saved to Downloads/Oyna.",
        "help.privacy_title": "Private & peer-to-peer",
        "help.privacy_body": "Connections go directly between your devices with end-to-end TLS encryption. Oyna collects no telemetry and sends no screen or input data to any server.",
        "hint.first_drop": "Tip: Drop files onto any open device window to send them directly.",
    ]

    private static let uz: [String: String] = [
        // Onboarding steps (docs/onboarding/steps.json)
        "onboarding.step.welcome": "Oynaga xush kelibsiz",
        "onboarding.step.name": "Ushbu qurilmaga nom bering",
        "onboarding.step.connections": "Ulanishning uch usuli",
        "onboarding.step.permissions": "Ruxsatlar",
        "onboarding.step.pair_first": "Birinchi qurilmani ulang",

        "onboarding.window_title": "Oynaga xush kelibsiz",
        "onboarding.welcome_body": "Oyna barcha qurilmalaringiz orasida ekran, sichqoncha, bufer va fayllarni bog'laydi.",
        "onboarding.continue": "Davom etish",
        "onboarding.back": "Orqaga",
        "onboarding.skip": "Hozircha o'tkazib yuborish",
        "onboarding.name_body": "Ulanganda yoki juftlashganda boshqa qurilmalar shu nomni ko'radi.",
        "onboarding.name_placeholder": "Mac nomi",
        "onboarding.name_preview_platform": "Mac",
        "onboarding.connections_body": "Juftlashganda har bir qurilma nimalarni ulashishini tanlang.",
        "onboarding.conn_once_title": "Faqat shu safar",
        "onboarding.conn_once_desc": "Qisqa tashrif. Hech narsa saqlanmaydi.",
        "onboarding.conn_saved_title": "Saqlangan",
        "onboarding.conn_saved_desc": "Tez-tez ishlatiladigan qurilma, masalan ish kompyuteri yoki do'stingiz noutbuki.",
        "onboarding.conn_mine_title": "Mening qurilmalarim",
        "onboarding.conn_mine_desc": "Faqat o'zingizning qurilmalaringiz. Ular bufer, fayllar va boshqalarni ulashadi.",
        "onboarding.permissions_body": "macOS ikki narsaga ruxsat so'raydi. Oyna ulardan faqat qurilmalaringizdan biri bu Mac'ni ochganda foydalanadi.",
        "onboarding.permissions_later": "Yetishmayotgan ruxsatlar sozlashni to'xtatmaydi — ularni keyinroq Qurilmalar ekranidagi banner orqali berishingiz mumkin.",
        "onboarding.local_network": "Mahalliy tarmoq",
        "onboarding.local_network_reason": "Wi-Fi tarmog'ingizdagi qurilmalarni topadi va ulanadi.",
        "onboarding.screen_recording": "Ekranni yozish",
        "onboarding.screen_recording_reason": "Bu Mac ekranini qurilmalaringizga yuboradi.",
        "onboarding.accessibility": "Maxsus imkoniyatlar",
        "onboarding.accessibility_reason": "Siz ruxsat bergan qurilmaga kursor va klaviaturani boshqarish imkonini beradi.",
        "onboarding.allow": "Ruxsat berish…",
        "onboarding.open_settings": "Sozlamalarni ochish",
        "onboarding.granted": "Berilgan",
        "onboarding.not_granted": "Berilmagan",
        "onboarding.start_at_login": "Tizimga kirganimda Oynani ishga tushirish",
        "onboarding.pair_first_body": "Shu Wi-Fi tarmog'idagi boshqa qurilmada Oynani oching, so'ng Yaqin atrofdan tanlang yoki bu Mac kodini ko'rsating.",
        "onboarding.find_nearby": "Yaqin qurilmalarni topish",
        "onboarding.show_pairing_code": "Bu Mac juftlash kodini / QR ko'rsatish",

        // Pairing & tiers (task 27)
        "pair_sheet.title": "%@ qo'shilsinmi?",
        "pair_sheet.instructions": "Ikkala ekranda ham bir xil kod ko'rinayotganini tekshiring.",
        "pair_sheet.question": "Kodlar mos keladimi?",
        "pair_sheet.no": "Yo'q",
        "pair_sheet.once": "Faqat shu safar",
        "pair_sheet.save": "Qurilmani saqlash",
        "pair_sheet.add_mine": "Mening qurilmalarimga qo'shish",
        "pair_sheet.mine_checkbox": "Bu mening o'z qurilmam",
        "pair_sheet.is_yours": "%@ sizning shaxsiy qurilmangizmi?",
        "pair_sheet.is_yours_hint": "Shaxsiy qurilmalaringiz bufer, fayllar va boshqalarni ulashadi.",
        "pair_sheet.yes_mine": "Ha, meniki",
        "pair_sheet.no_save": "Yo'q, saqlash",
        "pair_sheet.once_visit": "Faqat shu safar",
        "pair_sheet.codes_differ": "Kodlar mos emas",
        "pair_sheet.mine_hint": "Mening qurilmalarimga qo'shadi: qurilmalaringiz bufer, fayllar va boshqa imkoniyatlarni ulashadi hamda bir-birini taniydi.",
        "pair_sheet.soft_cap_warning": "Mening qurilmalarimda allaqachon %d ta qurilma bor. Ularning barchasi siznikimi?",
        "pair_sheet.mismatch_notice": "Saqlandi. Ikkinchi tomon uni Mening qurilmalarimga qo'shmadi.",
        "pair_sheet.once_hint": "Faqat shu safar — faqat joriy tashrif uchun ruxsat beradi. Hech narsa saqlanmaydi.",
        "pair_sheet.type_instead": "Boshqa ekran ko'rinmayaptimi? Kodini kiriting",
        "pair_sheet.use_code": "Ushbu kodni ishlatish",
        "visitor.save_title": "%@ saqlansinmi?",
        "visitor.save_body": "Har safar kod solishtirmasdan qayta ulanishi uchun bu qurilmani saqlang. U Mening qurilmalarimga emas, Saqlanganlarga qo'shiladi.",
        "visitor.save_button": "Ushbu qurilmani saqlash",

        // Devices & management
        "devices.title": "Qurilmalar",
        "devices.settings": "Sozlamalar",
        "devices.section_mine": "Mening qurilmalarim",
        "devices.section_saved": "Saqlangan",
        "devices.nearby": "Yaqin atrofda",
        "devices.stale_banner": "90 kundan beri ko'rinmadi: %@. Hali ham siznikimi?",
        "devices.stale_keep": "Qoldirish",
        "devices.ask_each_time": "Har safar so'rash",
        "devices.clipboard": "Bufer",
        "devices.files": "Fayllar",
        "devices.make_mine": "Mening qurilmam qilish",
        "devices.rename": "Nomini o'zgartirish…",
        "devices.rename_title": "Faqat shu qurilmada nomini o'zgartirish",
        "devices.rename_subtitle": "Asl nomi: %@",
        "devices.rename_placeholder": "Taxallus (asl nom uchun bo'sh qoldiring)",
        "devices.rename_reset": "Asl nomni ishlatish",
        "devices.remove": "Olib tashlash",
        "devices.remove_title": "%@ olib tashlansinmi?",
        "devices.remove_mine_message": "Barcha qurilmalaringizdan olib tashlanadi.",
        "devices.remove_saved_message": "Bu Mac'ni ko'rish uchun yana juftlashishi kerak bo'ladi.",
        "devices.manage": "Ruxsatlar…",
        "devices.saved_options": "Ruxsatlar va rozilik",
        "devices.save": "Saqlash",
        "devices.cancel": "Bekor qilish",
        "devices.done": "Tayyor",
        "devices.dismiss": "Yopish",
        "devices.permissions_banner_title": "Bu Mac'ni ulashish uchun ruxsatlar kerak",
        "devices.permissions_banner_action": "Ruxsatlarni tekshirish…",

        // Settings & Help (task 28)
        "settings.language": "Til",
        "language.system": "Tizim tili",
        "card.not_sharing": "%@ hozir ekran ulashmayapti. Ulanish uchun o'sha qurilmada ulashishni yoqing.",
        "card.waking": "Uyg'otilmoqda…",
        "card.asleep": "Uxlayapti · uyg'otish uchun bosing",
        "card.last_used_today": "Bugun ishlatilgan",
        "handoff.not_paired": "Bu qurilma hali bu Mac bilan juftlanmagan. Avval uni shu yerda qo‘shing.",
        "handoff.not_paired_named": "%@ hali bu Mac bilan juftlanmagan. Avval uni shu yerda qo‘shing.",
        "card.last_used_yesterday": "Kecha ishlatilgan",
        "card.last_used_days": "%d kun oldin ishlatilgan",
        "card.last_used_date": "%@ ishlatilgan",
        "card.menu_wake": "Uyg'otish",
        "card.wake_failed": "%@ ga uyg'otish signalini yuborib bo'lmadi.",
        "card.wake_timeout": "%@ uyg'onmadi. Uyg'otish Ethernet orqali yoki yaqinda Apple TV yoki HomePod bo'lsa yaxshiroq ishlaydi.",
        "settings.device_name": "Qurilma nomi",
        "settings.device_name_saved": "Saqlandi",
        "settings.stored_data": "Oyna nimalarni saqlaydi",
        "settings.help": "Yordam",
        "settings.replay_onboarding": "Tanishtiruvni qayta ko'rsatish",
        "settings.get_to_know": "Oyna bilan tanishish",
        "settings.send_report": "Hisobot yuborish…",
        "help.get_to_know_title": "Oyna bilan tanishish",
        "help.connections_body": "Faqat shu safar — bir marta ulanadi va hech narsa saqlamaydi. Saqlangan — har bir qurilma uchun Bufer, Fayllar va Har safar so'rash tugmalari bilan bitta juftlikni eslab qoladi. Mening qurilmalarim — o'z qurilmalaringizni bog'laydi.",
        "help.drop_title": "Fayl yuborish (Drop)",
        "help.drop_body": "Fayllarni ochiq qurilma oynasiga tashlang yoki menyudan Fayl yuborishni tanlang. Qabul qilingan fayllar Downloads/Oyna jildiga saqlanadi.",
        "help.privacy_title": "Maxfiy va to'g'ridan-to'g'ri",
        "help.privacy_body": "Ulanishlar to'g'ridan-to'g'ri qurilmalaringiz orasida shifrlangan TLS orqali amalga oshiriladi. Oyna telemetriya yig'maydi va serverga ma'lumot yubormaydi.",
        "hint.first_drop": "Maslahat: Fayllarni to'g'ridan-to'g'ri yuborish uchun ularni ochiq qurilma oynasiga tashlang.",
    ]

    private static let ru: [String: String] = [
        // Onboarding steps (docs/onboarding/steps.json)
        "onboarding.step.welcome": "Добро пожаловать в Oyna",
        "onboarding.step.name": "Назовите это устройство",
        "onboarding.step.connections": "Три способа подключения",
        "onboarding.step.permissions": "Разрешения",
        "onboarding.step.pair_first": "Подключите первое устройство",

        "onboarding.window_title": "Добро пожаловать в Oyna",
        "onboarding.welcome_body": "Oyna объединяет экраны, мышь, буфер обмена и файлы на всех ваших устройствах.",
        "onboarding.continue": "Продолжить",
        "onboarding.back": "Назад",
        "onboarding.skip": "Пропустить",
        "onboarding.name_body": "Другие устройства видят это имя при подключении и создании пары.",
        "onboarding.name_placeholder": "Имя Mac",
        "onboarding.name_preview_platform": "Mac",
        "onboarding.connections_body": "Выберите, чем делится устройство при сопряжении.",
        "onboarding.conn_once_title": "Только в этот раз",
        "onboarding.conn_once_desc": "Разовый доступ. Ничего не сохраняется.",
        "onboarding.conn_saved_title": "Сохранённые",
        "onboarding.conn_saved_desc": "Устройство, которым вы часто пользуетесь, например рабочий ПК или ноутбук друга.",
        "onboarding.conn_mine_title": "Мои устройства",
        "onboarding.conn_mine_desc": "Только ваши собственные устройства. Они делятся буфером, файлами и другим.",
        "onboarding.permissions_body": "macOS попросит разрешить два пункта. Oyna использует их только пока одно из ваших устройств открыло этот Mac.",
        "onboarding.permissions_later": "Отсутствующие разрешения не мешают завершить настройку — их можно выдать позже через баннер на экране «Устройства».",
        "onboarding.local_network": "Локальная сеть",
        "onboarding.local_network_reason": "Находит устройства в вашей сети Wi-Fi и подключается к ним.",
        "onboarding.screen_recording": "Запись экрана",
        "onboarding.screen_recording_reason": "Передаёт экран этого Mac на ваши устройства.",
        "onboarding.accessibility": "Универсальный доступ",
        "onboarding.accessibility_reason": "Позволяет разрешённому устройству двигать курсор и печатать.",
        "onboarding.allow": "Разрешить…",
        "onboarding.open_settings": "Открыть Настройки",
        "onboarding.granted": "Разрешено",
        "onboarding.not_granted": "Не разрешено",
        "onboarding.start_at_login": "Запускать Oyna при входе в систему",
        "onboarding.pair_first_body": "Откройте Oyna на другом устройстве в той же сети Wi-Fi, затем выберите его в разделе «Рядом» или покажите код этого Mac.",
        "onboarding.find_nearby": "Найти устройства рядом",
        "onboarding.show_pairing_code": "Показать код / QR этого Mac",

        // Pairing & tiers (task 27)
        "pair_sheet.title": "Добавить %@?",
        "pair_sheet.instructions": "Убедитесь, что на обоих экранах один и тот же код.",
        "pair_sheet.question": "Коды совпадают?",
        "pair_sheet.no": "Нет",
        "pair_sheet.once": "Только в этот раз",
        "pair_sheet.save": "Сохранить устройство",
        "pair_sheet.add_mine": "Добавить в «Мои устройства»",
        "pair_sheet.mine_checkbox": "Это моё собственное устройство",
        "pair_sheet.is_yours": "%@ — ваше собственное устройство?",
        "pair_sheet.is_yours_hint": "Ваши устройства делятся буфером обмена, файлами и не только.",
        "pair_sheet.yes_mine": "Да, моё",
        "pair_sheet.no_save": "Нет, сохранить",
        "pair_sheet.once_visit": "Только в этот раз",
        "pair_sheet.codes_differ": "Коды не совпадают",
        "pair_sheet.mine_hint": "Добавляет в «Мои устройства»: ваши устройства делятся буфером обмена, файлами и узнают друг о друге.",
        "pair_sheet.soft_cap_warning": "В «Моих устройствах» уже %d устройств. Все ли они ваши?",
        "pair_sheet.mismatch_notice": "Сохранено. Собеседник не добавил устройство в «Мои устройства».",
        "pair_sheet.once_hint": "«Только в этот раз» пускает только на один сеанс. Ничего не сохраняется.",
        "pair_sheet.type_instead": "Не видите другой экран? Введите его код",
        "pair_sheet.use_code": "Использовать этот код",
        "visitor.save_title": "Сохранить %@?",
        "visitor.save_body": "Сохраните это устройство, чтобы оно могло подключаться без сверки кода. Оно попадёт в «Сохранённые», а не в «Мои устройства».",
        "visitor.save_button": "Сохранить это устройство",

        // Devices & management
        "devices.title": "Устройства",
        "devices.settings": "Настройки",
        "devices.section_mine": "Мои устройства",
        "devices.section_saved": "Сохранённые",
        "devices.nearby": "Рядом",
        "devices.stale_banner": "Не появлялись 90 дней: %@. Всё ещё ваши?",
        "devices.stale_keep": "Оставить",
        "devices.ask_each_time": "Спрашивать каждый раз",
        "devices.clipboard": "Буфер обмена",
        "devices.files": "Файлы",
        "devices.make_mine": "Сделать моим устройством",
        "devices.rename": "Переименовать…",
        "devices.rename_title": "Переименовать только на этом устройстве",
        "devices.rename_subtitle": "Исходное имя: %@",
        "devices.rename_placeholder": "Псевдоним (оставьте пустым для исходного имени)",
        "devices.rename_reset": "Исходное имя",
        "devices.remove": "Удалить",
        "devices.remove_title": "Удалить %@?",
        "devices.remove_mine_message": "Удаляет устройство со всех ваших устройств.",
        "devices.remove_saved_message": "Чтобы снова видеть этот Mac, потребуется заново создать пару.",
        "devices.manage": "Доступ…",
        "devices.saved_options": "Разрешения и запрос",
        "devices.save": "Сохранить",
        "devices.cancel": "Отмена",
        "devices.done": "Готово",
        "devices.dismiss": "Закрыть",
        "devices.permissions_banner_title": "Нужны разрешения для показа этого Mac",
        "devices.permissions_banner_action": "Проверить разрешения…",

        // Settings & Help (task 28)
        "settings.language": "Язык",
        "language.system": "Как в системе",
        "card.not_sharing": "%@ сейчас не делится экраном. Включите общий доступ там для подключения.",
        "card.waking": "Будим…",
        "card.asleep": "Спит · нажмите, чтобы разбудить",
        "card.last_used_today": "Открывали сегодня",
        "handoff.not_paired": "Это устройство ещё не связано с этим Mac. Сначала добавьте его здесь.",
        "handoff.not_paired_named": "%@ ещё не связано с этим Mac. Сначала добавьте его здесь.",
        "card.last_used_yesterday": "Открывали вчера",
        "card.last_used_days": "Открывали %d дн. назад",
        "card.last_used_date": "Открывали %@",
        "card.menu_wake": "Разбудить",
        "card.wake_failed": "Не удалось отправить сигнал пробуждения на %@.",
        "card.wake_timeout": "%@ не проснулось. Пробуждение лучше работает по Ethernet или рядом с Apple TV или HomePod.",
        "settings.device_name": "Имя устройства",
        "settings.device_name_saved": "Сохранено",
        "settings.stored_data": "Что хранит Oyna",
        "settings.help": "Справка",
        "settings.replay_onboarding": "Показать приветственный тур снова",
        "settings.get_to_know": "Познакомиться с Oyna",
        "settings.send_report": "Отправить отчёт…",
        "help.get_to_know_title": "Познакомиться с Oyna",
        "help.connections_body": "«Только в этот раз» подключает на один визит без сохранения. «Сохранённые» запоминает пару с отдельными переключателями буфера, файлов и подтверждения. «Мои устройства» объединяют ваши устройства.",
        "help.drop_title": "Передача файлов (Drop)",
        "help.drop_body": "Перетащите файлы в окно открытого устройства или выберите «Отправить файлы…» в меню. Полученные файлы сохраняются в Загрузки/Oyna.",
        "help.privacy_title": "Приватность и P2P",
        "help.privacy_body": "Соединения идут напрямую между вашими устройствами с шифрованием TLS. Oyna не собирает телеметрию и не отправляет данные на серверы.",
        "hint.first_drop": "Совет: перетащите файлы в окно подключённого устройства, чтобы отправить их напрямую.",
    ]

    private static let es: [String: String] = [
        "onboarding.step.welcome": "Te damos la bienvenida a Oyna",
        "onboarding.step.name": "Pon nombre a este dispositivo",
        "onboarding.step.connections": "Tres formas de conectar",
        "onboarding.step.permissions": "Permisos",
        "onboarding.step.pair_first": "Empareja tu primer dispositivo",
        "onboarding.window_title": "Te damos la bienvenida a Oyna",
        "onboarding.welcome_body": "Oyna conecta tus pantallas, ratón, portapapeles y archivos entre todos tus dispositivos.",
        "onboarding.continue": "Continuar",
        "onboarding.back": "Atrás",
        "onboarding.skip": "Ahora no",
        "onboarding.name_body": "Otros dispositivos ven este nombre cuando te conectas o emparejas.",
        "onboarding.name_placeholder": "Nombre del Mac",
        "onboarding.name_preview_platform": "Mac",
        "onboarding.connections_body": "Elige cuánto comparte cada dispositivo al emparejarlo.",
        "onboarding.conn_once_title": "Solo esta vez",
        "onboarding.conn_once_desc": "Una visita rápida. No se guarda nada.",
        "onboarding.conn_saved_title": "Guardado",
        "onboarding.conn_saved_desc": "Un dispositivo que usas a menudo, como un PC del trabajo o el portátil de un amigo.",
        "onboarding.conn_mine_title": "Mis dispositivos",
        "onboarding.conn_mine_desc": "Solo tus propios dispositivos. Comparten portapapeles, archivos y más.",
        "onboarding.permissions_body": "macOS te pide permitir dos cosas. Oyna solo las usa mientras uno de tus dispositivos tiene este Mac abierto.",
        "onboarding.permissions_later": "Los permisos que falten no bloquean la configuración: puedes darlos después desde el aviso de la pantalla Dispositivos.",
        "onboarding.local_network": "Red local",
        "onboarding.local_network_reason": "Encuentra y conecta dispositivos en tu Wi-Fi.",
        "onboarding.pair_first_body": "Abre Oyna en otro dispositivo en la misma Wi-Fi y elígelo en Cerca, o muestra el código de emparejamiento de este Mac.",
        "onboarding.find_nearby": "Buscar dispositivos cercanos",
        "onboarding.show_pairing_code": "Mostrar el código de emparejamiento / QR de este Mac",
        "pair_sheet.title": "¿Añadir %@?",
        "pair_sheet.instructions": "Comprueba que ambas pantallas muestran el mismo código.",
        "pair_sheet.question": "¿Coinciden los códigos?",
        "pair_sheet.no": "No",
        "pair_sheet.once": "Solo esta vez",
        "pair_sheet.save": "Guardar dispositivo",
        "pair_sheet.add_mine": "Añadir a Mis dispositivos",
        "pair_sheet.mine_checkbox": "Es mi propio dispositivo",
        "pair_sheet.is_yours": "¿%@ es tu propio dispositivo?",
        "pair_sheet.is_yours_hint": "Tus propios dispositivos comparten portapapeles, archivos y más.",
        "pair_sheet.yes_mine": "Sí, es mío",
        "pair_sheet.no_save": "No, guardarlo",
        "pair_sheet.once_visit": "Solo esta visita",
        "pair_sheet.codes_differ": "Los códigos no coinciden",
        "pair_sheet.mine_hint": "Lo añade a Mis dispositivos: tus dispositivos comparten portapapeles, archivos y más, y se conocen entre sí.",
        "pair_sheet.soft_cap_warning": "Ya tienes %d dispositivos en Mis dispositivos. ¿Todos son tuyos?",
        "pair_sheet.mismatch_notice": "Guardado. La otra persona no lo añadió a Mis dispositivos.",
        "pair_sheet.once_hint": "Solo esta vez le da acceso solo durante esta visita. No se guarda nada.",
        "pair_sheet.type_instead": "¿No ves la otra pantalla? Escribe su código",
        "pair_sheet.use_code": "Usar este código",
        "visitor.save_title": "¿Guardar %@?",
        "visitor.save_body": "Guarda este dispositivo para que pueda volver a conectarse sin comparar un código. Se guarda en Guardados, no en Mis dispositivos.",
        "visitor.save_button": "Guardar este dispositivo",
        "devices.section_mine": "Mis dispositivos",
        "devices.section_saved": "Guardados",
        "devices.nearby": "Cerca",
        "devices.stale_banner": "Sin ver en 90 días: %@. ¿Sigue siendo tuyo?",
        "devices.stale_keep": "Conservar",
        "devices.ask_each_time": "Preguntarme cada vez",
        "devices.clipboard": "Portapapeles",
        "devices.files": "Archivos",
        "devices.make_mine": "Hacerlo mi dispositivo",
        "devices.rename": "Cambiar nombre…",
        "devices.rename_title": "Cambiar el nombre solo en este dispositivo",
        "devices.rename_subtitle": "Nombre original: %@",
        "devices.rename_placeholder": "Apodo (déjalo en blanco para usar el original)",
        "devices.rename_reset": "Usar el original",
        "devices.remove": "Quitar",
        "devices.remove_title": "¿Quitar %@?",
        "devices.remove_mine_message": "Lo quita de todos tus dispositivos.",
        "devices.remove_saved_message": "Tendrá que volver a emparejarse para ver este Mac.",
        "devices.manage": "Acceso…",
        "devices.saved_options": "Permisos y consentimiento",
        "devices.permissions_banner_title": "Faltan permisos para compartir este Mac",
        "devices.permissions_banner_action": "Revisar permisos…",
        "settings.language": "Idioma",
        "language.system": "Predeterminado del sistema",
        "card.not_sharing": "%@ no está compartiendo ahora. Activa Compartir allí para conectarte.",
        "card.waking": "Despertando…",
        "card.asleep": "En reposo · Haz clic para despertar",
        "card.last_used_today": "Usado hoy",
        "handoff.not_paired": "Ese dispositivo aún no está emparejado con este Mac. Añádelo aquí primero.",
        "handoff.not_paired_named": "%@ aún no está emparejado con este Mac. Añádelo aquí primero.",
        "card.last_used_yesterday": "Usado ayer",
        "card.last_used_days": "Usado hace %d días",
        "card.last_used_date": "Usado el %@",
        "card.menu_wake": "Despertar",
        "card.wake_failed": "No se pudo enviar la señal para despertar a %@.",
        "card.wake_timeout": "%@ no despertó. Despertar funciona mejor con cable Ethernet, o con un Apple TV o HomePod cerca.",
        "settings.device_name": "Nombre del dispositivo",
        "settings.device_name_saved": "Guardado",
        "settings.replay_onboarding": "Volver a mostrar la bienvenida",
        "settings.get_to_know": "Conoce Oyna",
        "help.get_to_know_title": "Conoce Oyna",
        "help.connections_body": "Solo esta vez conecta durante una visita sin guardar nada. Guardado recuerda una pareja concreta con ajustes de Portapapeles, Archivos y Preguntar cada vez para cada dispositivo. Mis dispositivos conecta tus propios dispositivos para que se reconozcan en todo tu grupo.",
        "help.drop_title": "Enviar archivos (Soltar)",
        "help.drop_body": "Arrastra y suelta archivos en la ventana de cualquier dispositivo abierto, o elige Enviar archivos en el menú. Los archivos recibidos se guardan en Descargas/Oyna.",
        "help.privacy_title": "Privado y entre dispositivos",
        "help.privacy_body": "Las conexiones van directamente entre tus dispositivos con cifrado TLS de extremo a extremo. Oyna no recopila telemetría ni envía datos de pantalla o de entrada a ningún servidor.",
        "hint.first_drop": "Consejo: suelta archivos en la ventana de cualquier dispositivo abierto para enviarlos directamente.",
    ]
}
