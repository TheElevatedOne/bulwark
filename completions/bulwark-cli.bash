# bash completion for bulwark-cli
_bulwark_cli() {
    local cur prev words cword
    _init_completion || return
    local opts="--sim --sim-pid --device --allow-writes --unverified-layout --no-restore -v --verbose -h --help -V --version"
    local cmds="list models xinput-mode app-mode info profile-index profile light codec read raw rumble sniff dock calibrate bridge dongle-guard batch"
    case $prev in
        --sim-pid) return ;;
        --device)
            COMPREPLY=($(compgen -W "$(bulwark-cli list 2>/dev/null | awk '/^[0-9]/{print $1}')" -- "$cur"))
            return ;;
    esac
    local i cmd="" sub="" n=0
    for ((i = 1; i < cword; i++)); do
        case ${words[i]} in
            --sim-pid|--device) ((i++)) ;;
            -*) ;;
            *) if [[ -z $cmd ]]; then cmd=${words[i]}; elif [[ -z $sub ]]; then sub=${words[i]}; fi; ((n++)) ;;
        esac
    done
    if [[ $cur == -* ]]; then COMPREPLY=($(compgen -W "$opts" -- "$cur")); return; fi
    case $cmd in
        "") COMPREPLY=($(compgen -W "$cmds" -- "$cur")) ;;
        profile)
            case $n in
                1) COMPREPLY=($(compgen -W "dump image save restore write default check" -- "$cur")) ;;
                2) case $sub in
                       dump|image|save|restore|write) COMPREPLY=($(compgen -W "1 2 3 4 5" -- "$cur")) ;;
                       check) _filedir ;;
                   esac ;;
                *) _filedir ;;
            esac ;;
        light) if ((n == 1)); then COMPREPLY=($(compgen -W "save restore" -- "$cur")); else _filedir; fi ;;
        codec) if ((n == 1)); then COMPREPLY=($(compgen -W "decode encode" -- "$cur")); else _filedir; fi ;;
        profile-index) ((n == 1)) && COMPREPLY=($(compgen -W "1 2 3 4" -- "$cur")) ;;
        batch) COMPREPLY=($(compgen -W "$cmds" -- "$cur")) ;;
    esac
}
complete -F _bulwark_cli bulwark-cli
