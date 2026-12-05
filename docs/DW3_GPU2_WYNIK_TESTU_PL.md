# FilmCraft DW3 GPU2 — potwierdzony wynik eksportu

Data zgłoszenia wyniku: **5 grudnia 2026 r.**

Po zastosowaniu DW3 GPU2 użytkownik potwierdził skrócenie przetwarzania tego samego fragmentu z **ponad 6 minut do 33 sekund**.

| Wartość | Wynik |
| --- | --- |
| Długość fragmentu | 10,08 s, 252 klatki |
| Konfiguracja eksportu z rozmowy | 3840×2160, 25 kl./s, H.265 Main 10 SDR, Intel Quick Sync przez FFmpeg, CBR 80 Mb/s |
| Efekty | Input LUT, korekcja Basic/Creative, Creative Look, wyostrzanie; bez odszumiania |
| Poprzedni czas GPU1 | ponad 360 s |
| Nowy czas GPU2 zgłoszony przez użytkownika | 33 s |
| Przyspieszenie | ponad 10,9×, w przybliżeniu 11× |
| Skrócenie czasu | ponad 90,8% |
| Cel 5× | przekroczony ponad dwukrotnie w tym teście |

To wynik zgłoszony przez użytkownika dla konkretnego projektu i komputera z Intel Iris Xe. Nie jest uniwersalną gwarancją przyspieszenia każdego projektu.

## Co zmieniono

W GPU1 połączenie LUT-u z pozostałą korekcją i wyostrzaniem nie mieściło się w obsługiwanej ścieżce efektów GPU. Mimo zaznaczonego renderowania GPU przygotowanie takiej klatki wracało do CPU.

GPU2 obejmuje cały używany zestaw efektów ścieżką GPU: Input LUT, Basic/Creative, Creative Look oraz Sharpen, z zachowaniem kolejności i wartości parametrów. Dodatkowo usprawniono odczyt gotowych klatek i przesyłanie natywnych płaszczyzn 16-bit, poprawiono lokalność buforów rozmycia na CPU i zastosowano docelowy profil release: thin LTO, jedna jednostka generowania kodu.

Eksport Main 10 zachowuje ścieżkę **obraz zmiennoprzecinkowy → RGB48 → FFmpeg → HEVC Main 10**. Szybki odczyt RGBA8 dotyczy eksportu 8-bit. Zachowano funkcję odszumiania DW3.

Zmiany w kodzie na GitHub: commit `85a948344b8c55d711e005bdf7d18e819d98135d` (identyczne pliki źródłowe jak lokalny commit użyty do kompilacji: `49a084bab6d8a30791a6f377a76a91c2048edf64`), baza DW3 `2f59d1d405650110a413990ec7bd5f4cb7913a68`. Pochodzenie adaptowanych zmian upstream i ich licencje podano w [NOTICE](../NOTICE), [ATTRIBUTION.md](../ATTRIBUTION.md) oraz [opisie technicznym GPU2](dw3-gpu2-acceleration.md).

## Kontrole przed udostępnieniem

- Color: 36 zaliczonych testów.
- Render: 286 zaliczonych, 4 oznaczone jako ignored lub ręczny benchmark.
- GPU: 69 zaliczonych, 4 istniejące ignored; wymagany programowy adapter Vulkan.
- Export: 166 zaliczonych, 1 znany błąd obecny w bazie DW3: `settings_tests::h265_is_a_format_that_needs_a_registered_encoder`. Test nie został zmieniony ani pominięty.
- Formatowanie, Clippy pięciu zmienionych bibliotek, warstwy zależności, zasoby i sprawdzenie WASM czterech zmienionych bibliotek zaliczone. WASM zgłasza ostrzeżenia dotyczące funkcji wyłącznie natywnych.
- Gotowy AppImage uruchomiono w GUI i wyeksportowano po jednej rzeczywistej klatce 4K w Main oraz Main 10, ze znacznikiem `hvc1`; licznik kompozytora GPU: 2, fallback: 0. Test wykonano na programowym Vulkan i CPU libx265.
- Obraz kontrolny CPU PNG był identyczny w GPU1, GPU2 i oficjalnej 0.21.0. Maksymalna różnica surowego RGB48 GPU2 względem GPU1 wyniosła 1 poziom w skali 0–65535.
- Windows jest kompilacją krzyżową; nie uruchamiano go w środowisku testowym na natywnym Windows. Paczki pozostają oznaczone TEST.

## Osobny pomiar przygotowania klatek na CPU

Przed testem użytkownika wykonano trzy pomiary po 16 klatek własnego materiału 4K25 Main10 z parametrami korekcji projektu. GPU było wyłączone, a diagnostyczny odbiornik odbierał surowe klatki bez rzeczywistej kompresji HEVC. Mediany wyniosły:

| Wyjście | GPU1 | GPU2 | Przyspieszenie |
| --- | ---: | ---: | ---: |
| 8-bit | 13,578 s | 9,483 s | 1,43× |
| 10-bit | 13,464 s | 10,039 s | 1,34× |

Te pomiary dotyczą przygotowania klatek na CPU. Wynik **33 s** powyżej pochodzi z późniejszego praktycznego testu użytkownika i obejmuje jego eksport. Są to dwa różne zakresy pomiaru.

## Gotowe paczki GPU2 TEST

| Paczka | SHA-256 |
| --- | --- |
| FilmCraft_DW3_GPU2_Windows_x64_TEST.zip | `4bc49a69ef333df1a611c185f2e99790aa5c0f2aa5a2096c7b2718c634c32ba5` |
| FilmCraft_DW3_GPU2_MX23_x86_64_TEST.AppImage | `2382f6da2ec984d514905e088ea4189816ea35f70afa0c7de76aedf47f92b633` |

Paczki przeszły kontrolę integralności i zgodności zawartych binariów z wynikami kompilacji. FFmpeg pozostaje oddzielnym programem.
