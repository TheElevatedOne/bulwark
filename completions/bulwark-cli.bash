# bash completion for bulwark-cli
_bulwark_cli() {
    local cur prev words cword
    _init_completion || return
    local opts="--sim --sim-pid --device --read-only --allow-writes --unverified-layout --no-backup
        -v --verbose -h --help -V --version"
    local cmds="list status monitor calibrate usb-mode bridge profile dock light backup restore batch rumble app-mode
        xinput-mode dongle-guard models codec read raw sniff"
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
    if [[ $cur == -* ]]; then
        case $cmd in
            monitor) opts="--json" ;;
            bridge) opts="--no-motion" ;;
            dongle-guard) opts="--power-cycle" ;;
        esac
        COMPREPLY=($(compgen -W "$opts" -- "$cur"))
        return
    fi
    case $cmd in
        "") COMPREPLY=($(compgen -W "$cmds" -- "$cur")) ;;
        profile)
            case $n in
                1) COMPREPLY=($(compgen -W "dump write switch save restore image default check" -- "$cur")) ;;
                2) case $sub in
                       dump|write|switch|save|restore|image) COMPREPLY=($(compgen -W "1 2 3 4 5" -- "$cur")) ;;
                       check) _filedir json ;;
                   esac ;;
                *) _filedir ;;
            esac ;;
        dock)
            case $n in
                1) COMPREPLY=($(compgen -W "auto sleep led brightness" -- "$cur")) ;;
                2) case $sub in
                       auto|led) COMPREPLY=($(compgen -W "on off" -- "$cur")) ;;
                       brightness) COMPREPLY=($(compgen -W "0 25 50 75 100" -- "$cur")) ;;
                   esac ;;
            esac ;;
        light)
            if ((n == 1)); then
                COMPREPLY=($(compgen -W "off steady breathe cycle json write save restore" -- "$cur"))
            elif [[ $sub == @(write|save|restore) ]]; then
                _filedir
            fi ;;
        codec) if ((n == 1)); then COMPREPLY=($(compgen -W "decode encode" -- "$cur")); else _filedir; fi ;;
        backup|restore) _filedir -d ;;
        calibrate) ((n == 1)) && COMPREPLY=($(compgen -W "triggers sticks both motion" -- "$cur")) ;;
        usb-mode) ((n == 1)) && COMPREPLY=($(compgen -W "standard advanced" -- "$cur")) ;;
        bridge) COMPREPLY=($(compgen -W "log" -- "$cur")) ;;
        batch) COMPREPLY=($(compgen -W "$cmds" -- "$cur")) ;;
    esac
}
complete -F _bulwark_cli bulwark-cli
