# File e directory

Tutto ciò che QuickRust conserva su disco: la sua home directory, la sua cache, ciò che scrive in un repository e per quanto tempo vengono conservati i record.

QuickRust crea le sue directory con modalità 0700. I percorsi qui sotto usano la home predefinita, `~/.qrust`; `QRUST_HOME` la sposta per intero.

## La home di QuickRust {#quickrusts-home}

| Percorso | Contenuto | Se lo cancelli |
|---|---|---|
| `~/.qrust/bin/` | QuickRust (`qrust`, `qrust-rustc-wrapper`): link all'installazione di un gestore di pacchetti, oppure copie proprie di QuickRust quando l'ha installato un archivio o una build dal sorgente; `cargo` e i programmi della toolchain come link a `qrust` ([Comandi](commands.md#toolchain-programs)); i programmi installati da `qrust install` | i link vengono ricreati dal comando successivo; i programmi installati vanno persi |
| `~/.qrust/config.toml` | la configurazione di QuickRust dell'utente ([Configurazione](configuration.md)) | è tua |
| `~/.qrust/setup.json` | ciò che ha fatto `qrust setup`: dove ha installato, l'installazione del gestore di pacchetti a cui è collegato (`installed_by`), quali file della shell ha modificato, che cosa ha importato, e il digest di ogni binario di QuickRust che esso o `qrust self update` ha installato (così un aggiornamento riconosce i proxy creati da una release precedente, che su Windows ne sono copie); letto da `qrust doctor`, `qrust self update` e `qrust self uninstall` | `qrust setup` lo riscrive |
| `~/.qrust/env`, `~/.qrust/env.fish` | gli script che i file di avvio della shell caricano per mettere `~/.qrust/bin` al primo posto nel `PATH` | `qrust setup` li riscrive |
| `~/.qrust/installs.json` | ciò che `qrust install` ha installato, per radice e pacchetto (`qrust install --list`) | usa invece `qrust uninstall` |
| `~/.qrust/toolchains/` | le toolchain Rust installate da QuickRust (`qrust toolchain list`); `channels.json` indica quale release corrisponde a ciascun canale, quella predefinita e le toolchain collegate | usa `qrust toolchain remove`; una toolchain cancellata viene installata di nuovo al suo uso successivo |
| `~/.qrust/cargo/` | la home di Cargo di QuickRust: `config.toml`, `credentials.toml` (modalità 0600), l'indice e i sorgenti del registro, i checkout git | le directory del registro e di git vengono scaricate di nuovo; `config.toml` e `credentials.toml` sono tuoi |
| `~/.qrust/workspaces/<id>/` | per ogni workspace: `workspace.json` (la sua radice), `sessions/` (i record delle esecuzioni), `events/` (gli eventi grezzi di rustc e l'output salvato), `runs/` (i report analizzati), `index/units.json` (gli ultimi fingerprint noti delle unità), `benchmarks/`, `remediations/`, `restore/` (i journal delle modifiche dei benchmark in corso, con gli originali dei file sorgente; non sono cronologia) | la cronologia va persa e, con un journal in `restore/`, anche l'originale di un file sorgente modificato da un benchmark. Una pulizia rimuove i dati di un workspace che non esiste più ([Cronologie di workspace che non esistono più](#histories-of-workspaces-that-are-gone)) |
| `~/.qrust/workspaces/<id>/prebuilt/` | gli stamp delle build riuscite in un terminale: i file da cui ciascuna dipendeva, con dimensioni e orari (al massimo 32 per workspace) | la build successiva interroga Cargo |
| `~/.qrust/active/` | un file per ogni sessione in corso | solo mentre non è in esecuzione alcun comando di QuickRust |
| `~/.qrust/cargo-runs/` | un file vuoto per ogni processo di QuickRust che può eseguire un Cargo con la home di Cargo di QuickRust, chiamato con il suo id di processo, e il `.lock` sotto cui vengono scritti. Un programma della toolchain che QuickRust esegue con il suo nome (`rust-analyzer`, `rustfmt`, …) non ne ha: un Cargo che esegue è il `cargo` di QuickRust, che ha il proprio, così il rust-analyzer di un editor non impedisce alla pulizia di Cargo di essere eseguita; una pulizia esegue la pulizia di Cargo solo mentre nessuno di essi è in esecuzione ([Raccolta](#collection)). Un file il cui processo non esiste più non prenota nulla e viene rimosso dal comando o dalla pulizia successivi. Un comando che non riesce a scrivere il proprio file si ferma prima di eseguire Cargo. `.cleaning` è presente mentre una pulizia esegue la pulizia di Cargo: quando è iniziata e quale home di Cargo pulisce ([Interrompere una raccolta](#ending-a-collection)) | solo mentre non è in esecuzione alcun comando di QuickRust |
| `~/.qrust/linker/ld` | un link al `wild` in uso ([Fast mode](fast-mode.md#linker)) | ricreato dalla build successiva |
| `~/.qrust/self-update.json` | ciò che hanno trovato i controlli di un QuickRust più recente ([Aggiornare QuickRust](../how-to/install.md#know-when-there-is-a-new-release)): quando è iniziato l'ultimo, il registry e il canale che ha letto, la release più recente lì, perché l'ultimo non è terminato se non è terminato, e quando è stata detta per l'ultima volta una release più recente; letto dalle build, da `qrust self check` e da `qrust doctor` | un controllo parte dopo la build successiva |
| `~/.qrust/self-update.log` | l'output dell'ultimo controllo in background | il controllo successivo lo riscrive |
| `~/.qrust/notices/` | i marcatori delle note mostrate una volta sola o una volta all'ora | le note vengono mostrate di nuovo |
| `~/.qrust/cache/` | la cache di QuickRust (vedi sotto), a meno che `qrust cache move` non l'abbia messa altrove | vedi sotto |
| `~/.qrust/cache.json` | dove si trova la cache di QuickRust, quando `qrust cache move` l'ha messa altrove ([Dove si trova la cache](#where-the-cache-is)) | la cache torna a essere `~/.qrust/cache/`, e quella spostata resta dov'è |
| `~/.qrust/cache.lock` | tenuto, in modo condiviso, da ogni comando di QuickRust mentre usa la cache, e in modo esclusivo da `qrust cache move` | ricreato dal comando successivo |
| `~/.qrust/cache-move.json` | uno spostamento della cache in corso | solo mentre non è in corso alcuno spostamento |

`<id>` sono le prime 16 cifre esadecimali dello SHA-256 del percorso canonico della radice del workspace.

## Dove si trova la cache {#where-the-cache-is}

La cache è `~/.qrust/cache/` a meno che `qrust cache move DIR` non l'abbia spostata ([Comandi](commands.md#storage)): ogni comando successivo allo spostamento, e il wrapper del compilatore sotto di esso, la usa in `DIR`. Nulla di ciò che contiene va perso o viene ricompilato: le directory di build restano aggiornate com'erano, e la cache degli artefatti conserva ogni voce. Un binario che il driver del compilatore di QuickRust ricollega dagli oggetti della sua ultima compilazione viene compilato per intero una volta, alla sua ricompilazione successiva, perché quegli oggetti sono indicati da dove si trovavano.

- Sullo stesso disco della cache, lo spostamento la rinomina. Su un altro disco, copia la cache e poi rimuove quella vecchia. La copia conserva l'orario di modifica e i permessi di ogni file, i link simbolici come link, e i file che la cache degli artefatti condivide con le directory di build come un solo file. Un link simbolico verso la cache tramite il suo percorso assoluto viene puntato alla stessa cosa nella nuova posizione. Una copia che non ci sta non viene avviata.
- I limiti della cache (`cache.max-size`, `cache.min-free`) sono quelli del disco su cui si trova. Il conteggio su cui si basavano i limiti del vecchio disco viene scartato, e la cache viene contata di nuovo sul nuovo disco. I download di Cargo restano in `~/.qrust/cargo/`: contano per `cache.max-size`, e quando la cache si trova su un altro disco rimuoverli non ne libera spazio.
- Ogni comando di QuickRust tiene `~/.qrust/cache.lock` mentre usa la cache. Uno spostamento li aspetta, dicendo quali sono in esecuzione; un comando che parte durante uno spostamento lo aspetta, poi usa la cache nella nuova posizione.
- Uno spostamento che si ferma a metà (la macchina perde l'alimentazione, il processo viene terminato) viene completato o annullato dal successivo comando di QuickRust che si trova da solo; fino ad allora lo registra `~/.qrust/cache-move.json`.
- `~/.qrust/cache.json` indica la directory della cache. Quando quella directory manca (su un disco non montato), ogni comando che ha bisogno della cache si ferma e lo dice, invece di compilare in una cache nuova e vuota, e `qrust doctor` lo segnala. Monta il disco, oppure sposta la cache altrove, dove riparte vuota.
- I percorsi dentro la cache cambiano: `qrust path` stampa la nuova directory target di un workspace. Un programma che ne aveva conservata una da prima dello spostamento non la trova più.

I report esportati scrivono la directory della cache come `$QRUST_CACHE`.

## La cache di QuickRust {#quickrusts-cache}

Tutto ciò che si trova nella cache di QuickRust può essere ricompilato o scaricato di nuovo. QuickRust la mantiene entro `cache.max-size` e lascia libero `cache.min-free` del suo disco ([Configurazione](configuration.md#keys)), rimuovendo ciò che libera di più per quanto a lungo è rimasto inutilizzato ([Raccolta](#collection)).

| Percorso | Contenuto |
|---|---|
| `builds/<name>-<id>/` | la directory target di ogni workspace (`qrust path`): l'output della build di Cargo. `<name>` è il nome della directory del workspace (al massimo 24 caratteri; tutto ciò che non è lettera, cifra, `-` o `_` viene sostituito da `_`) |
| `builds/<name>-<id>.<variant>/` | la directory target di una [variante di build](configuration.md#keys) di quel workspace (`build.variant`), con un record e un lock propri come qualsiasi directory di build |
| `builds/<name>-<id>.hold-<pid>` | una prenotazione di quella directory di build da parte del processo in esecuzione `<pid>` (`qrust path --hold-for`); una volta terminato il processo non prenota più nulla, e la prenotazione successiva o la pulizia successiva la rimuove |
| `builds/<name>-<id>.json`, `builds/<name>-<id>.lock` | a quale workspace appartiene una directory di build e quando è stata usata l'ultima volta; il lock che un comando tiene mentre usa la directory |
| `builds/<name>-<id>/qrust-bench/` | le directory di build di benchmark ed esperimenti, ciascuna con un marcatore `.qrust-owned` e una propria cache degli artefatti (`.qrust-artifacts/`) |
| `artifacts/` | la cache degli artefatti |
| `drivers/<commit>-<host>-<source>/` | il driver del compilatore di QuickRust per un compilatore, una toolchain e un sorgente del driver (`qrust driver status`); `failed/` conserva il report di ogni crate su cui ha fallito |
| `drivers/could-not-build/<commit>-<host>-<key>` | perché non è stato possibile compilare il driver per un compilatore, una toolchain e una versione di QuickRust: finché c'è, le build non riprovano (`qrust driver status` lo mostra, `qrust driver build` riprova) |
| `src/` | i sorgenti dei programmi in corso di installazione o già installati: crate copiati dalla home di Cargo di QuickRust (con il loro lockfile pubblicato conservato come `.qrust-published.lock`) e cloni `--git`; `<copy>.lock` mentre un'installazione ne usa uno |
| `downloads/` | gli archivi delle toolchain in corso di download (ripresi dopo un'interruzione) |
| `memo/rustc/` | il `rustc -vV` di ogni compilatore, richiesto una sola volta per binario |
| `memo/roots/` | a quale workspace appartiene una directory, secondo quanto detto da `cargo locate-project` (richiesto di nuovo quando cambia un `Cargo.toml` da lì verso l'alto) |
| `collected/<name>-<id>.json` | che una pulizia ha rimosso questa directory di build: quando, perché e quanto. Il comando successivo del workspace lo dice in una `NOTE` e lo rimuove; se ne va con il suo workspace, o dopo 30 giorni senza essere letto |
| `tmp/` | ciò che una pulizia sta cancellando; prima viene rinominato qui. Ciò che una pulizia interrotta ha lasciato qui viene rimosso da una pulizia successiva, quando ha più di un'ora |
| `usage.json` | l'ultimo conteggio della cache, lo spazio libero del disco in quel momento, ciò che le pulizie hanno rimosso e che gli snapshot del volume conservano, per snapshot, e, quando il lavoro in corso ha tenuto la cache sopra la sua dimensione, quando il primo di esso esce da `cache.working-window` (`window_ends_ns`); un conteggio che QuickRust non riesce a scrivere fa fallire la pulizia, e uno in un formato più vecchio non vale come conteggio (la pulizia successiva conta di nuovo) |
| `gc-log.jsonl` | una riga per pulizia (le ultime 200): per tipo e motivo, quante cose sono state rimosse e i loro byte; le directory di build e i sorgenti dei programmi rimossi, per percorso; il riepilogo di Cargo, o perché i download di Cargo sono stati lasciati; lo spazio libero da cui è partita e il suo obiettivo; e, quando è terminata senza raggiungere il suo obiettivo (`unmet`), ciò che ha conservato e perché (`left`: directory di build, sorgenti e download di Cargo per percorso, il resto contato per tipo e motivo) |
| `gc.lock` | tenuto da una pulizia in corso |

### Raccolta {#collection}

Una pulizia rimuove, in quest'ordine:

1. tutto ciò che nulla può più usare: directory di build di workspace che non esistono più, driver di toolchain che non esistono più, directory di driver vecchie di un giorno in cui non è stato compilato alcun driver, record di driver non compilabili conservati da un'altra versione di QuickRust, download incompleti vecchi di una settimana, memo vecchi di un mese, residui in `tmp/`;
2. finché la cache supera `cache.max-size` o il disco scende sotto `cache.min-free`: directory di build, voci degli artefatti e sorgenti dei programmi installati, finché la cache non scende sotto il 90% di `cache.max-size` e il disco non ha libero il 125% di `cache.min-free`. Ciascuno è pesato secondo la sua dimensione per il tempo trascorso dal suo ultimo uso, e il più pesante va per primo: una directory di 4 GiB inutilizzata da un'ora va prima di una di 100 MiB inutilizzata da due, e a parità di dimensione va prima la più vecchia. Il lavoro in corso (vedi sotto) va per ultimo, e solo per lo spazio libero del disco o per `qrust gc --to`;
3. i crate e i checkout git scaricati nella home di Cargo di QuickRust, rimossi da Cargo stesso (`cargo -Zgc clean gc`): secondo le età consuete di Cargo a ogni pulizia e, finché i limiti sono ancora superati, quelli inutilizzati da un mese, una settimana, un giorno e `cache.working-window`, nell'ordine. Quelli usati entro la finestra fanno parte del lavoro in corso (sotto). Per i limiti, i download vengono rimossi solo quando tutto ciò che può essere rimosso è almeno un decimo dello spazio che ancora serve; meno di così non avvicinerebbe la cache ai suoi limiti, e le build successive li scaricherebbero di nuovo. Solo mentre nessun comando di QuickRust sta eseguendo un Cargo (`~/.qrust/cargo-runs/`). Altrimenti vengono lasciati alla pulizia successiva, cosa che `qrust gc` e `qrust cache status` riportano. La pulizia di Cargo cancella i suoi record dei registri che non trova nella home di Cargo, come quello temporaneo su cui compila `cargo package`, e un Cargo in esecuzione che tiene uno di quei record si ferma con un errore interno. Un comando che parte mentre la pulizia di Cargo è in corso la attende e lo dice.

Una pulizia conta da sé ciò che libera e non misura di nuovo il disco finché non termina: altri programmi scrivono sul disco nel frattempo, e uno snapshot conserva i blocchi di ogni file modificato prima che fosse creato. Su macOS, QuickRust elenca gli snapshot del volume APFS della cache, tra cui gli snapshot locali orari di Time Machine. Un file rimosso la cui ultima modifica (secondo il suo tempo di cambio di stato) precede il più recente di essi è conservato da quello. Ciò che una pulizia ha rimosso e che uno snapshot conserva viene registrato in `usage.json` sotto quello snapshot e contato come libero, prima e dopo i comandi e dalla pulizia successiva, finché quello snapshot esiste. Questo dura al massimo un giorno, la vita di uno snapshot locale di Time Machine. Tutto il resto che il disco non mostra è stato usato da altri programmi, e conta il valore del disco stesso. QuickRust non vede snapshot su Linux o Windows: una cache coperta da uno snapshot di btrfs o ZFS viene pulita secondo il solo valore del disco.

Il lavoro in corso è una directory di build il cui workspace esiste ancora e che un comando ha usato entro `cache.working-window` (8 ore per default). Una pulizia non la rimuove per riportare la cache sotto `cache.max-size`: la rimuove solo finché il disco è sotto `cache.min-free`, o finché la cache supera la dimensione chiesta da `qrust gc --to`, e solo dopo tutto ciò che è fuori dalla finestra. Così le directory di build dei workspace che compilano insieme su una stessa macchina restano tra una build e l'altra, anche quando insieme superano `cache.max-size`; a limitarle è lo spazio libero del disco. Una pulizia che il lavoro in corso lascia sopra la dimensione stampa una riga `kept` per ciascuna di queste directory (`the work in hand: used 2 hours ago, within the 8 hours of cache.working-window`), ed è di nuovo dovuta per la dimensione solo quando la cache è cresciuta di un altro decimo di `cache.max-size`, o quando il primo di quel lavoro è uscito dalla finestra.

I crate e i checkout git usati entro la finestra vengono conservati allo stesso modo: ciò che è stato scaricato per il lavoro in corso resta finché resta quel lavoro, e le sue build non hanno bisogno della rete. Solo per lo spazio libero del disco o per `qrust gc --to` Cargo rimuove quelli inutilizzati da un'ora, poi da 15 minuti.

Non vengono mai rimossi: tutto ciò che è stato usato negli ultimi 15 minuti; una directory di build tenuta da un comando di QuickRust o in cui un Cargo tiene un lock; una directory di build che un processo in esecuzione tiene (vedi sotto); un sorgente tenuto da un'installazione; una voce degli artefatti i cui file sono collegati da una directory di build in uso o dal lavoro in corso. Un comando di QuickRust che non riesce a bloccare la sua directory di build contro le pulizie si ferma con un errore che nomina il lock, invece di compilare in una directory che una pulizia potrebbe rimuovere. Una pulizia dura minuti, quindi subito prima di rimuovere una directory di build verifica di nuovo, sotto il lock della directory, se è prenotata o è stata usata: un'esecuzione che parte durante una pulizia conserva ciò che ha prenotato. Le dimensioni sono i blocchi allocati; un file con più hard link viene contato una sola volta e liberato con il suo ultimo link.

Un processo in esecuzione tiene una directory di build, qualunque sia la sua età, quando:

- la prenota con `qrust path --hold-for <pid>`;
- esegue un programma da lì (il binario di un harness di test, un server compilato lì);
- lavora in essa, o nel checkout del suo workspace: la cima del working tree git in cui si trova il workspace e, sopra di essa, ogni superprogetto di cui è un submodule (una shell, un editor o la sessione di un agente lì compilerà di nuovo). Senza un repository, o quando quella cima sarebbe la home o una directory sopra di essa, il checkout è il workspace stesso.

QuickRust legge il programma e la directory di lavoro di ogni processo: `/proc` su Linux, libproc su macOS, la tabella dei processi del kernel (`kern.proc`) su FreeBSD, l'elenco dei processi e i parametri di ciascun processo su Windows. Li confronta con una directory di build e con il suo checkout tramite i loro percorsi reali, quindi un processo che nomina una directory attraverso un collegamento simbolico, una junction, un nome breve (8.3) o un'unità `subst` la tiene comunque. I processi che non può leggere (quelli di un altro utente, a meno che QuickRust non giri come root) non tengono nulla. Una pulizia che non riesce affatto a elencare i processi non rimuove nulla e fallisce.

Una directory di build rimossa da una pulizia lascia un avviso in `collected/`. Il comando successivo del workspace (una build, qualsiasi comando di Cargo, `qrust path`) dice una volta che cosa è stato rimosso, quando, perché e quanto:

```text
NOTE QuickRust's cache removed this workspace's build directory /home/me/.qrust/cache/builds/app-aa6b388726e8cac5 just now (the bounds needed room, and nothing had used it for 3 hours; 4.5 MiB): what was built there is built again by the next build
```

Una pulizia che termina senza raggiungere il suo obiettivo (`unmet`) elenca ciò che ha conservato e perché: `qrust gc` stampa una riga `kept` per ciascuno, e `gc-log.jsonl` li registra sotto `left`. I download che restano sono uno di questi, con il percorso della home di Cargo di QuickRust.

| Innesco | Raccolta |
|---|---|
| dopo ogni comando, quando il disco è sotto `cache.min-free` (contando ciò che le pulizie hanno rimosso e che gli snapshot del volume conservano), la cache supera `cache.max-size` dello spazio libero perso dall'ultimo conteggio, oppure è passato un giorno dall'ultimo conteggio; non entro 15 minuti da una pulizia che non è riuscita a rientrare nei limiti. Quando il lavoro in corso ha tenuto la cache sopra la sua dimensione, la dimensione conta solo quando la cache ha perso un altro decimo di `cache.max-size` di spazio libero, o quando il primo di quel lavoro è uscito da `cache.working-window` | `qrust gc --background`, scollegato, alla priorità più bassa, senza tenere aperti l'input, l'output o l'errore standard del comando; nulla con `cache.gc = "off"`, e la raccolta resta dovuta per il comando successivo |
| prima di un comando, quando il disco è sotto un quarto di `cache.min-free` (contato allo stesso modo) | nel comando, per al massimo dieci secondi, con una `NOTE`; i download di Cargo e le cronologie di workspace che non esistono più non vengono toccati |
| `qrust gc` | subito |

`qrust cache status` mostra l'ultimo conteggio e le pulizie recenti; `qrust gc --dry-run` elenca ciò che una pulizia rimuoverebbe.

### Cronologie di workspace che non esistono più {#histories-of-workspaces-that-are-gone}

Ogni pulizia, tranne quella prima di un comando su un disco quasi pieno, rimuove anche la cronologia dei workspace che non esistono più, qualunque sia lo spazio disponibile: ogni `~/.qrust/workspaces/<id>/` la cui cartella radice del workspace non esiste più e che nulla ha usato per 7 giorni. È più dei 15 minuti che attende una directory di build, perché una cronologia non può essere ricreata.

Restano:

- la cronologia di un workspace la cui cartella radice esiste, qualunque cosa contenga;
- quella la cui cartella radice QuickRust non può esaminare (permessi mancanti, un disco guasto);
- quella con il journal di un benchmark in `restore/`, per quanto vecchia: contiene l'unico originale di un file sorgente in cui c'è ancora la modifica del benchmark ([Benchmark](benchmarks.md)). Se quell'originale non ti serve più, cancella i dati a mano;
- `~/.qrust/workspaces/_none/`, per i comandi eseguiti fuori da un workspace.

Un workspace su un disco non montato appare come uno che non esiste più. La sua cronologia resta per 7 giorni dopo l'ultimo uso. Se dopo quel termine una pulizia viene eseguita mentre il disco è ancora assente, la cronologia va persa. Il workspace in sé non viene toccato, e la sua build successiva inizia una nuova cronologia.

`qrust gc` elenca ciascuna come `workspace histories`, e `qrust gc --dry-run` elenca ciò che verrebbe rimosso. Le cronologie non fanno parte della cache: non contano per `cache.max-size`, e `qrust cache status` non le conta. Lo spazio che restituiscono conta per `cache.min-free` quando sono sul disco della cache.

### Interrompere una raccolta {#ending-a-collection}

Una raccolta può essere interrotta in qualunque momento, da un segnale, chiudendo il suo terminale o terminando il suo albero di processi, e la cache resta integra:

- Tutto ciò che rimuove dalla cache di QuickRust viene prima rinominato in `tmp/`. Ciò che non è sparito dal suo posto è intero; ciò che è rimasto in `tmp/` viene rimosso da una raccolta successiva, quando ha più di un'ora.
- Una cronologia che rimuove viene prima rinominata in `~/.qrust/workspaces/.removing/`. Ciò che vi è rimasto viene rimosso alla pulizia successiva.
- `usage.json` e `gc-log.jsonl` vengono sostituiti per intero. Una raccolta interrotta prima di scrivere il suo conteggio lascia l'ultimo conteggio, così la raccolta resta dovuta dopo il comando successivo.
- `gc.lock` e il lock in `~/.qrust/cargo-runs/` vengono rilasciati dal sistema operativo quando il processo che li tiene termina.
- La pulizia di Cargo cancella un download file per file, e Cargo considera intero un sorgente estratto o un checkout il cui file marcatore è ancora presente. Una raccolta scrive `~/.qrust/cargo-runs/.cleaning` prima di eseguire la pulizia di Cargo e lo rimuove quando la pulizia di Cargo è terminata per intero. La pulizia di Cargo tiene il lock in `~/.qrust/cargo-runs/` finché non termina, anche quando la raccolta che l'ha avviata è terminata prima, e un comando che eseguirebbe Cargo la attende. Il comando successivo che esegue Cargo, o la raccolta successiva, trova `.cleaning` e prima rimuove ogni download che la pulizia di Cargo può avere iniziato a rimuovere: un sorgente estratto, un checkout, un clone git o un indice, di cui una qualunque directory è cambiata dall'inizio della pulizia. Cargo scarica o estrae di nuovo ciò che serve a una build. Quando la pulizia di Cargo fallisce, lo fa la raccolta stessa.

## Programmi della toolchain all'interno di una toolchain {#toolchain-programs-inside-a-toolchain}

| Percorso | Contenuto |
|---|---|
| `~/.qrust/toolchains/<id>/bin/.qrust-engine` (`.qrust-engine.exe` su Windows) | un hard link al `cargo` della toolchain, che QuickRust esegue affinché Cargo passi oltre il `cargo` di QuickRust come `CARGO` ([Compatibilità](compatibility.md#nested-invocations)); non per le toolchain collegate |

## In una directory di build {#in-a-build-directory}

`<outputs>` è dove Cargo scrive gli output di un'unità: `<target>/<profile>/deps/` con Cargo prima della 1.100, la directory propria dell'unità `<target>/<profile>/build/<package>/<hash>/out/` con Cargo 1.100 e successivi.

| Percorso | Contenuto |
|---|---|
| `<outputs>/<unit>.qrust-svh` | l'hash dell'interfaccia di una libreria (early cut-off) |
| `<outputs>/<unit>.rlink`, `<unit>.qrust-objects/`, `<unit>.qrust-relink` | gli oggetti conservati di un binario e ciò da cui sono stati compilati, per ricollegarlo |

Se ne vanno insieme al resto della directory (`cargo clean`).

## In un repository {#in-a-repository}

QuickRust scrive in un repository solo su richiesta.

| Percorso | Scritto da |
|---|---|
| `.qrust/config.toml` | te, oppure `qrust fix --apply` per una correzione `safe` |
| `.qrust/budgets.toml` | te ([Budget](budgets.md)) |
| `.qrust/baselines/<name>.json` | `qrust baseline set` |
| il percorso di `measurement.report` / `QRUST_REPORT` | ogni build, quando è impostato |
| il file di `qrust report -o FILE` | quel comando |
| un file sorgente del workspace, temporaneamente | lo scenario di benchmark `small-edit`, che lo ripristina ([Benchmark](benchmarks.md#source-edits)) |

In un progetto non viene creata alcuna directory `target/`.

## Setup {#setup}

`qrust setup` scrive:

- `~/.qrust/bin/` con `qrust`, `qrust-rustc-wrapper` e i link ai programmi; si rifiuta di sostituire lì un file che non sia di QuickRust. Avviato dall'installazione di un gestore di pacchetti, `qrust` e `qrust-rustc-wrapper` sono link a quelli del pacchetto, tramite il percorso indicato dal suo marcatore; avviato da qualsiasi altra cosa, sono copie;
- `~/.qrust/env` e `~/.qrust/env.fish`;
- una riga contrassegnata `# Added by `qrust setup`: QuickRust's bin first on PATH` in `~/.profile`, e in `~/.bash_profile`, `~/.bashrc` e `~/.zshenv` dove esistono (`~/.zshenv` anche quando `zsh` è nel `PATH`); `~/.config/fish/conf.d/qrust.fish` quando esiste `~/.config/fish`; su Windows, il `PATH` dell'utente tramite PowerShell (niente di tutto questo con `--no-modify-path`);
- una sola volta, da `$CARGO_HOME` o da `~/.cargo`: `credentials.toml` e le tabelle `[registries]`, `[registry]`, `[source]`, `[net]` e `[http]` di `config.toml`, in `~/.qrust/cargo/` (le tabelle che non ha importato vengono elencate);
- `~/.qrust/setup.json`.

`qrust self uninstall --yes` rimuove `~/.qrust`, la cache di QuickRust dove l'ha messa `qrust cache move`, e le righe e i file elencati sopra che `qrust setup` ha aggiunto. rustup e `~/.cargo` non vengono mai modificati.

### L'installazione di un pacchetto {#a-packages-installation}

La formula di Homebrew, il deb e l'rpm mettono `qrust-installed-by.json` accanto al `qrust` che installano (Homebrew: `$(brew --prefix)/opt/quickrust/libexec/`; deb e rpm: `/opt/quickrust/`). Indica il gestore di pacchetti, il percorso del `qrust` del pacchetto che resta lo stesso tra le sue versioni, e i comandi che lo aggiornano e lo rimuovono. QuickRust lo legge accanto al file a cui si risolve `qrust`: `qrust setup` crea allora i link a quel percorso, e `qrust self update` e `qrust self uninstall` indicano il comando del gestore e non cambiano nulla. Un marcatore che non si può leggere, o che indica un altro binario, è un errore, e non viene mai preso per un'installazione senza marcatore.

## Conservazione {#retention}

| Chiave | Predefinito | Conservati per workspace |
|---|---|---|
| `measurement.keep-runs` | 200 | record delle esecuzioni e report |
| `measurement.keep-raw-events` | 20 | eventi grezzi di rustc e output salvato, delle esecuzioni analizzate |

La potatura viene eseguita circa un comando ogni 32. Stamp delle build già compilate: al massimo 32 per workspace. Log delle pulizie: le ultime 200 voci.
