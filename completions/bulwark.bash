# bash completion for bulwark (GUI)
_bulwark() {
    local cur prev words cword
    _init_completion || return
    case $prev in
        --sim-pid) return ;;
        --page) COMPREPLY=($(compgen -W "overview buttons sticks motion triggers vibration test" -- "$cur")); return ;;
        --screenshot|--render-art) _filedir png; return ;;
    esac
    COMPREPLY=($(compgen -W "--dry-run --sim-pid --read-only --allow-writes --unverified-layout --page --screenshot
        --render-art --self-test -h --help -V --version" -- "$cur"))
}
complete -F _bulwark bulwark
