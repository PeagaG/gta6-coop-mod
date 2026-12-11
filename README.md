# GTA VI Co-op Mod Universal (v1.3.0)

Mod Co-op Standalone em Rust para **GTA VI (build Xbox `1.0.2.1`, Title ID `7952987A`)** rodando no **LarpCity** (e emuladores compatíveis), **100% independente** (não precisa do Menyoo-DX12, compatível com DLSS Frame Generation / Streamline, FSR 3 e Intel/AMD x86-64-v3).

---

## 🤖 Prompt Pronto para a IA do seu Amigo Instalar Automaticamente

Copie e cole o bloco abaixo na IA do PC do seu amigo (Antigravity, Cursor, Claude Code, Codex, etc.):

```text
Instale e configure o mod GTA VI Co-op Universal (v1.3.0) no meu PC a partir do repositório:
https://github.com/PeagaG/gta6-coop-mod

Siga estes passos exatamente nesta ordem e com segurança total:
1. Localize automaticamente a pasta do meu emulador LarpCity onde está o `larp.exe` (ex.: `C:\Larp-Oficial\bin\larp.exe` ou outra pasta no PC). Confirme se o jogo não está aberto; se estiver, me avise para fechar antes de copiar as DLLs.
2. FAÇA PRIMEIRO UM BACKUP COMPLETO DO MEU SAVE SOLO (`data\7952987A` dentro da pasta do LarpCity, ou `%LOCALAPPDATA%\larp\data\7952987A`) em uma pasta/zip datada de backup e confirme a contagem de arquivos copiados. Nunca apague ou sobrescreva meu save original.
3. Baixe o pacote compilado mais recente da Release `v1.3.0` em:
   https://github.com/PeagaG/gta6-coop-mod/releases/latest
   (arquivo `GTA6-Coop-Mod-v1.3.0-Windows-x64.zip`).
4. Extraia o pacote e instale dentro da pasta `bin\` do meu LarpCity:
   - Se já existir um `dxgi.dll` (como Menyoo-DX12 ou OptiScaler), renomeie o existente para `dxgi_chain.dll` para chain-loading transparente.
   - Copie o `dxgi.dll` do mod para `bin\dxgi.dll`.
   - Copie `coopStuff\coop_core.dll` e `coopStuff\coop_config.ini` para `bin\coopStuff\`.
5. Pergunte meu apelido (nome de jogador) e configure `player_name` em `bin\coopStuff\coop_config.ini`, mantendo `relay = 72.60.255.96:7777` e `room_code = VICE6` (ou o código de sala que eu informar).
6. Ao finalizar, confirme todos os arquivos instalados, o caminho do backup do meu save e me diga como abrir o jogo e apertar `F5` -> `Salas` -> `Atualizar Lista de Salas Online` -> `Entrar` para jogar com a animação de transição pelo céu sem fechar o jogo.
```

---

## ✨ Recursos da v1.3.0

- **Bolsas de Dinheiro, Espólios, Joias & Coleta Real Compartilhada (`object_pool` + `create_object_direct` + inventário):**
  - Qualquer bolsa, arma, joia ou espólio dropado no chão perto de você é detectado automaticamente no `object_pool`, replicado com física real no chão do seu amigo (acompanhando posição/rolagem) e **desaparece dos dois mundos ao ser coletado!**
  - **Coleta real apertando `[E]`:** ao chegar perto de um espólio/bolsa dropado pelo amigo, o HUD mostra `[E] Pegar Bolsa de Dinheiro / Espolio`, creditando o **dinheiro real na carteira (`+$5.000` oficial no HUD)** e entregando os **itens reais (`Bag of Cash`, `Jewelry`, `Duffel Bag`)** no inventário!
  - **Bolsa de Assalto nas Costas (`Duffel Bag` 3D):** sincronizada ao vivo entre os jogadores + opção no menu `F5` → `Dupla` para jogar Bolsa de Dinheiro (`$5.000`) ou Espólio de Joias/Ouro (`$2.500`) no chão para dividir o lucro!

- **Menu Visual In-Game (`F5`) + Pílula HUD Vice City** (overlay Win32 transparente `0 ms` GPU — zero hook em DX12/Streamline, mantendo DLSS Frame Generation intacto):
  - **Aba `Salas`:**
    - **Criar Sala (Ser Host + Publicar):** cria a sala ao vivo, publica automaticamente na lista online da VPS e envia o save em segundo plano.
    - **Entrar na Sala (Transição no Céu):** lista em tempo real as salas abertas na VPS (`GET /salas`) e entra **sem fechar o jogo**!
    - **Animação Cinematográfica no Céu (`sky_cam.rs`):** câmera sobe em 3 saltos (*Zoom Out* `+35 m → +115 m → +290 m`), voa pelas nuvens até o Host enquanto troca automaticamente para o **2º protagonista (`Jason ↔ Lucia`)**, sincroniza hora, clima, estrelas da polícia e até 24 NPCs/Polícia, e desce em 3 mergulhos (*Zoom In*) direto ao lado do amigo!
  - **Aba `Dupla`:** troca coordenada `Jason ↔ Lucia` (`Ctrl+F11` / `F11`), Carona/TP (`F12`), Sistema de Revive (`F11`), e **Voz/Xingamentos reais** (`PageUp` Xingar, `PageDown` Cumprimentar, Provocar, Comemorar) com **resposta automática em voz real dos NPCs próximos**!
  - **Aba `Mundo`:** Anti-Slow-Motion (`1.0x` real na roda de armas `LB`, rádio e Modo Foco), Slow-Motion Compartilhado opcional, Sync de até 24 NPCs/Polícia e nível de procurado compartilhado.
  - **Aba `Assaltos`:** 3 Assaltos Co-op em Free Roam sincronizados (*Assalto Relâmpago 3★*, *Fuga Extrema SWAT 4★*, *Extração da Dupla 500 m*).
- **Ponte de Script Thread nativa `1.0.2.1` (`script_bridge.rs`):**
  - Andar, trotar e correr (sprint) com animação real das pernas (`TASK_GO_TO_COORD_ANY_MEANS` + `TASK_STAND_STILL`), sem deslizar.
  - Agachar (`TASK_DUCK`), Pular (`TASK_JUMP`), Armas reais na mão (`SET_CURRENT_PED_WEAPON` + inventário) e Mirar andando (`TASK_GO_TO_COORD_WHILE_AIMING_AT_COORD`).
  - Roupas HD reais (`MetaPed` LOD0) sincronizadas ao vivo.
- **Isolamento de Save do Host (`2-ENTRAR-NO-MUNDO-DO-HOST.cmd`):** caso queiram iniciar juntos no mesmo arquivo `.sav` de progresso da história do Host, o launcher baixa o save em uma pasta isolada via `$env:LARP_DATA_DIR`, preservando 100% intacto o save solo do amigo.

---

## 🎮 Controles Rápidos

| Tecla | Ação |
| :--- | :--- |
| **`F5`** | Abrir / Fechar Menu Visual Co-op (`Setas` navegam, `Enter` seleciona, `Backspace` fecha) |
| **`PageUp`** | Xingar / Insultar com voz real (NPC próximo responde xingando de volta!) |
| **`PageDown`** | Cumprimentar com voz real (NPC próximo responde!) |
| **`F11`** | Reanimar parceiro caído / Aceitar troca `Jason ↔ Lucia` |
| **`Ctrl + F11`** | Pedir troca coordenada `Jason ↔ Lucia` |
| **`F12`** | Entrar de carona no carro do parceiro (ou ir até ele) |
| **`End`** | Pausar / Reativar Co-op (voltar ao modo solo) |
| **`Insert`** | Hot-Reload ao vivo de `coop_core.dll` |

---

## 🛠️ Compilar do Código-Fonte

```powershell
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --workspace
```

As DLLs compiladas saem em `target\release\dxgi.dll` e `target\release\coop_core.dll`.

> **Aviso Legal:** Este repositório contém **apenas código-fonte autoral em Rust e scripts auxiliares**. Nenhum arquivo, executável, asset ou dado do jogo está incluído.
