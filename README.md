# Puls

Monitor systemu w Rust: **interfejs terminalowy (TUI)** oraz **dashboard WWW** dla jednej lub wielu maszyn.

> **English summary.** Puls is a system monitor written in Rust. `puls` is a terminal UI (ratatui) that works over SSH:
> CPU per core, memory/swap, disks, network throughput, temperatures, a sortable/filterable process table with a
> kill-confirmation dialog and four themes. `puls-agent` samples a host and POSTs JSON (shared bearer token) to
> `puls-server` (axum), which keeps a bounded in-memory history per host (optionally persisted in SQLite), evaluates
> configurable alert rules and serves a dependency-free web dashboard (vanilla JS, SVG charts, no build step).
> The server binds to `127.0.0.1` by default and refuses to listen elsewhere without a token. Everything is
> configured with one TOML file. UI strings are English, docs are Polish. This is a portfolio piece rebuilt from an
> old Python student project (see "Pochodzenie"). Tests: unit + an end-to-end test that runs a real server and the
> real agent loop. The server exposes Prometheus `/metrics`, supports CSV history export, and validates configuration
> on load.

![Dashboard WWW, ciemny motyw, aktywny alert](docs/screenshots/web-dashboard-dark.png)

![TUI, widok przeglądu](docs/screenshots/tui-overview.png)

Zrzuty: [dashboard jasny](docs/screenshots/web-dashboard.png), [TUI jako zrzut tekstowy](docs/screenshots/tui-overview.txt).
Wszystkie zrzuty pochodzą z **trybu demo** (`--demo`): trzy fikcyjne hosty (`web-01`, `db-01`, `worker-01`) i wymyślone procesy,
żadne dane prawdziwej maszyny nie trafiają do dokumentacji. Zrzut TUI w PNG to ramka ratatui wyrenderowana do HTML
(ukryta flaga `--render-html`) i sfotografowana w przeglądarce.

## Co to jest

| Komponent | Crate | Rola |
|---|---|---|
| Rdzeń | `puls-core` | zbieranie metryk (`sysinfo`), bufor kołowy, reguły alertów, konfiguracja TOML, wspólne typy |
| TUI | `puls` | lokalny dashboard w terminalu (ratatui + crossterm) |
| Agent | `puls-agent` | co kilka sekund próbkuje maszynę i wysyła JSON do serwera |
| Serwer | `puls-server` | REST API, historia, alerty, dashboard WWW (axum) |

Metryki: CPU (suma i rdzenie), pamięć i swap, dyski, przepustowość sieci, temperatury (jeśli system je udostępnia),
najbardziej obciążające procesy, load average, uptime.

## Architektura

```mermaid
flowchart LR
    subgraph host1[Maszyna A]
        TUI[puls TUI] --> CORE1[puls-core: Collector]
        AG1[puls-agent] --> CORE1
    end
    subgraph host2[Maszyna B]
        AG2[puls-agent] --> CORE2[puls-core: Collector]
    end
    AG1 -- "POST /api/ingest (JSON + Bearer token)" --> SRV
    AG2 -- "POST /api/ingest" --> SRV
    subgraph SRV[puls-server 127.0.0.1:8787]
        ST[(Store: RingBuffer na host)] --- AL[reguły alertów]
        ST -. opcjonalnie .-> DB[(SQLite)]
        API[REST API + statyczny dashboard]
    end
    BR[Przeglądarka] -- "GET /, /api/*, odpytywanie co 2 s" --> API
```

```
 puls-agent --(HTTP/JSON, Bearer)--> puls-server --(REST /api/*)--> przeglądarka
      |                                  |  \__ SQLite (opcjonalnie)
 puls-core::Collector              Store + alerty (puls-core::alerts)
 (sysinfo)                         RingBuffer<Point> na każdy host
```

Decyzje projektowe:

- **Historia to `Point`, nie pełny `Snapshot`.** Do wykresów i alertów wystarczy kilka liczb na próbkę (CPU, RAM%,
  swap%, najpełniejszy dysk, najgorętszy czujnik, sieć). Pełny `Snapshot` (rdzenie, procesy, dyski) trzymany jest tylko
  jako ostatni, więc pamięć serwera rośnie liniowo z liczbą hostów, nie z ich procesami. SQLite przechowuje te same `Point`.
- **Alerty to trwałe przekroczenie.** Reguła `for_samples = N` odpala się dopiero, gdy próg jest przekroczony w N kolejnych
  próbkach (bez migotania przy pojedynczym skoku). Host offline nie ma aktywnych alertów.
- **Dashboard bez kroku budowania.** Trzy pliki statyczne wkompilowane w binarkę (`include_str!`), wykresy to SVG rysowane
  w czystym JS. Dane z sieci wstawiane są wyłącznie przez `textContent`/DOM (nazwy hostów i procesów są niezaufane), a
  nagłówek CSP zabrania skryptów i stylów spoza `self`.
- **Odpytywanie zamiast WebSocketów.** Przeglądarka pyta co 2 s; przy takiej częstotliwości jest prościej i równie płynnie.

## Wymagania i budowanie

Rust 1.95 lub nowszy (wymaga go `sysinfo` 0.40). SQLite jest wkompilowany (`rusqlite` z `bundled`, potrzebny kompilator C).

```bash
cargo build --release
# binarki: target/release/{puls,puls-agent,puls-server}
```

## Uruchamianie

### TUI (lokalnie albo przez SSH)

```bash
cargo run --release -p puls            # albo: puls
puls --theme nord --refresh 500
puls --json                            # jedna próbka jako JSON, bez terminala
```

Klawisze: `?` pomoc, `Tab`/`1`/`2` widok (przegląd / procesy), `↑↓ PgUp PgDn Home End` zaznaczenie,
`c m p n` sortowanie (CPU, pamięć, PID, nazwa; ponowne naciśnięcie odwraca), `r` odwróć, `/` filtr po nazwie lub PID,
`k` / `Del` / `F9` zakończenie procesu **z oknem potwierdzenia** (`y` SIGTERM, `f` SIGKILL, `n` anuluj),
`spacja` pauza, `t` motyw (dark, light, nord, mono), `q` / `Esc` / `Ctrl-C` wyjście.

TUI odmawia wysłania sygnału do PID 1 i do samego siebie. Motyw `mono` nie używa kolorów (poziom obciążenia oznaczają
pogrubienie i podkreślenie), więc działa na każdym terminalu.

### Tryb demo

Syntetyczne metryki (CPU, pamięć, sieć, dyski, procesy, jeden aktywny alert "Disk almost full" na hoście `db-01`) bez
dotykania prawdziwej maszyny; krzywe są funkcją czasu, więc historia jest od razu wypełniona:

```bash
puls --demo                      # TUI z danymi hosta db-01 (zabijanie procesów wyłączone)
puls-server --demo               # serwer + dashboard z 3 fikcyjnymi hostami, tylko na adresie loopback
puls-agent --demo --server http://127.0.0.1:8787   # agent wysyłający te same fikcyjne hosty do zwykłego serwera
```

Serwer w trybie demo nie zapisuje niczego do SQLite. Generator: [`crates/puls-core/src/demo.rs`](crates/puls-core/src/demo.rs).

### Serwer + agent

```bash
export PULS_TOKEN="$(head -c 24 /dev/urandom | base64)"   # wspólny sekret

puls-server                                  # http://127.0.0.1:8787
puls-server --sqlite puls.db                 # z trwałą historią

puls-agent --server http://127.0.0.1:8787 --name moj-komputer --interval 2
```

Otwórz `http://127.0.0.1:8787`. Widok: lista hostów z kropką online/offline i licznikiem alertów, kafle (CPU, pamięć,
swap, najpełniejszy dysk, temperatura, sieć) ze znacznikiem progu alertu, wykresy z wyborem zakresu (1 do 30 min) i
podpowiedzią po najechaniu, rdzenie, dyski, procesy, baner alertów (migający przy krytycznych, tytuł karty pokazuje liczbę
alertów), przełącznik motywu jasny/ciemny.

Dla wielu maszyn uruchom agenta na każdej z nich, wskazując ten sam serwer i token. Zdalne agenty łączą się przez tunel SSH
lub reverse proxy z TLS (patrz "Bezpieczeństwo").

Gdy serwer jest niedostępny, agent stosuje wykładnicze opóźnienie między próbami (`interval × 2^błędy`, góra 60 s)
i automatycznie wraca do normalnego tempa po pierwszym udanym wysłaniu.

### Docker (serwer)

```bash
docker build -t puls-server .
docker run --rm -p 127.0.0.1:8787:8787 -e PULS_TOKEN=zmien-mnie -v puls-data:/data puls-server
```

Obraz działa jako użytkownik bez uprawnień, zapisuje SQLite w `/data` i słucha na `0.0.0.0` wewnątrz kontenera (serwer nie
wystartuje tam bez tokenu). Port publikuj tylko na `127.0.0.1`.

### Agent jako usługa systemd (użytkownika)

Przykładowa jednostka: [`deploy/puls-agent.service`](deploy/puls-agent.service) (instrukcja w komentarzu na początku pliku).
Niczego nie instaluje się automatycznie.

## Konfiguracja

Jeden plik TOML dla wszystkich programów, każdy klucz opcjonalny. Wzór: [`puls.example.toml`](puls.example.toml).
Kolejność szukania: `--config ŚCIEŻKA`, `./puls.toml`, `~/.config/puls/puls.toml`. Zmienna `PULS_TOKEN` nadpisuje tokeny
agenta i serwera. Flagi CLI nadpisują plik (`--help` w każdym programie).

```toml
[server]
bind = "127.0.0.1:8787"
history_len = 900            # próbek na host w pamięci
sqlite_path = "puls.db"      # opcjonalnie
offline_after_secs = 15

[agent]
server_url = "http://127.0.0.1:8787"
interval_secs = 2
exclude_mounts = ["/mnt/prywatny"]   # ukryj dyski

[[alerts]]                   # własne reguły zastępują domyślne
name = "Wysokie CPU"
metric = "cpu"               # cpu | memory | swap | disk | temperature | net_rx | net_tx (MiB/s)
op = "above"                 # above | below
threshold = 90
for_samples = 5              # przez tyle kolejnych próbek
severity = "warning"         # warning | critical
```

Domyślne reguły: CPU > 90% przez 5 próbek, pamięć > 90% przez 3, dysk > 95% (krytyczny), temperatura > 85 °C przez 3 (krytyczny).

Walidacja: po wczytaniu pliku konfiguracyjnego program sprawdza spójność wartości — `server.history_len ≥ 10`,
`server.max_hosts ≥ 1`, `server.offline_after_secs ≥ 1`, `agent.interval_secs ≥ 1`, a w regułach alertów: niepusta
nazwa, brak duplikatów, `for_samples ≥ 1` oraz próg metryk procentowych w zakresie 0–100. Przykład komunikatu błędu:
`server.history_len: 5 < 10`. Program kończy się z błędem, zanim otworzy jakiekolwiek połączenie.

## API

| Metoda i ścieżka | Opis |
|---|---|
| `POST /api/ingest` | agent wysyła `{host, snapshot}`; wymaga `Authorization: Bearer <token>`; `204` / `400` / `401` / `413` / `503` |
| `GET /api/hosts` | lista hostów z ostatnimi wartościami, stanem online i liczbą alertów |
| `GET /api/hosts/{name}` | szczegóły: ostatni `Snapshot`, aktywne alerty |
| `GET /api/hosts/{name}/history?limit=300&points=300` | historia (uśredniana do `points`) i statystyki min/średnia/max |
| `GET /api/hosts/{name}/history.csv?limit=300` | eksport historii do CSV (`Content-Disposition: attachment`) |
| `GET /api/alerts?severity=warning\|critical&host=<nazwa>` | aktywne alerty (opcjonalnie: `severity` – co najmniej ta ważność, `host` – tylko ten host) |
| `GET /api/rules` | reguły alertów |
| `GET /metrics` | metryki w formacie Prometheus (`text/plain; version=0.0.4`) |
| `GET /healthz` | `ok` |

Przykład: `curl -s localhost:8787/api/hosts | jq`.

## Bezpieczeństwo

- Serwer nasłuchuje na **127.0.0.1** domyślnie. Przy adresie innym niż loopback **odmawia startu bez tokenu**.
- Agent uwierzytelnia się współdzielonym tokenem (nagłówek Bearer, porównanie w stałym czasie). Token sprawdzany jest **przed**
  parsowaniem ciała żądania. Token najlepiej podawać przez `PULS_TOKEN` (nie trafia do historii powłoki ani do pliku w repo).
- **Transport to zwykły HTTP.** Przez internet używaj tunelu SSH (`ssh -L 8787:127.0.0.1:8787 serwer`) albo reverse proxy z TLS
  (Caddy, nginx); inaczej token i metryki płyną jawnym tekstem.
- **Odczyt (dashboard i `GET /api/*`) nie wymaga logowania.** Jest to świadome uproszczenie dla wersji lokalnej; przy
  wystawieniu poza maszynę dodaj uwierzytelnianie na reverse proxy.
- Walidacja wejścia: limit ciała 512 KiB, nazwa hosta `[A-Za-z0-9._-]{1,64}`, limity długości list, maks. liczba hostów
  (`max_hosts`), nagłówki `Content-Security-Policy`, `X-Frame-Options`, `nosniff`.
- TUI wysyła sygnały tylko po potwierdzeniu i nigdy do PID 1 ani do siebie. Agent i serwer nie wykonują żadnych poleceń zdalnie.

## Testy

```bash
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Pokrycie: bufor kołowy, agregacja metryk (min/średnia/max, downsampling) wraz z testami właściwości (inwarianty
niezależne od rozmiaru wejścia), reguły alertów (próg, trwałość, brak czujnika,
parsowanie TOML), serializacja JSON, konfiguracja (walidacja zakresów i duplikatów), sortowanie/filtr/dialog zabijania
w TUI, renderowanie TUI
(`TestBackend`, małe i puste terminale), magazyn hostów z odtwarzaniem z SQLite, oraz test end-to-end
(`crates/puls-server/tests/e2e.rs`): prawdziwy serwer na porcie efemerycznym i prawdziwa pętla agenta, sprawdzenie API,
alertów, odrzucenia złego tokenu, złego JSON, zbyt dużego ciała i nagłówków bezpieczeństwa.

## Znane ograniczenia

- Brak TLS w samym serwerze (zakładany reverse proxy) i brak logowania do odczytu.
- Dashboard odpytuje API; nie ma WebSocketów ani push.
- Temperatury zależą od czujników udostępnianych przez system (w kontenerach i na części VM ich nie ma; wtedy kafel pokazuje "n/a").
- Testowane na Linuksie (Debian). `sysinfo` wspiera też macOS i Windows, ale tego nie sprawdzano; wysyłanie sygnałów w TUI
  przez `kill_with` ma sens na Unixie.
- Obraz Docker i jednostka systemd są dołączone jako przykłady; w środowisku, w którym powstał projekt, nie budowano obrazu
  ani nie instalowano jednostki.
- Zrzut TUI w PNG jest renderowany z bufora ratatui, nie jest zrzutem prawdziwego emulatora terminala (stąd drobne szwy między znakami blokowymi).

## Pochodzenie

Projekt jest przebudową studenckiego skryptu w Pythonie z 2023/2024 (monitor procesów, analiza pamięci, aktywność sieciowa;
tylko Windows, interfejs menu w konsoli). Z oryginału zachowano ideę: jedno narzędzie do podglądu procesów, pamięci i sieci.
Reszta (architektura agent/serwer, TUI, dashboard, alerty, testy) powstała od nowa w Rust i nie zawiera kodu oryginału.
To praca do portfolio, nie produkt do wdrożeń produkcyjnych.

Licencja: MIT.
