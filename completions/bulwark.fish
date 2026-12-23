# fish completion for bulwark (GUI)
complete -c bulwark -f
complete -c bulwark -l dry-run -d 'Use a simulated G7 Pro'
complete -c bulwark -l sim-pid -x -d 'Simulate another model (hex product id)'
complete -c bulwark -l read-only -d 'Never send commands that change the controller'
complete -c bulwark -l unverified-layout -d 'Use the unverified byte layout on real hardware'
complete -c bulwark -l page -x -a 'home buttons sticks triggers motion vibration lights controller test' -d 'Open on a page'
complete -c bulwark -l screenshot -r -F -d 'Render the window to a PNG and quit'
complete -c bulwark -l render-art -r -F -d 'Draw only the controller illustration'
complete -c bulwark -l self-test -d 'Exercise the GUI against the simulator'
complete -c bulwark -l self-test-device -d 'The same with the real controller'
complete -c bulwark -s h -l help -d 'Show help'
complete -c bulwark -s V -l version -d 'Show the version'
