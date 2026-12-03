# Synthesize the operator benchmarks from `cargo run --example
# estimate_operators` out of context and print Vivado's counts beside the
# estimate. Usage: vivado -mode batch -source vivado_operators.tcl -tclargs DIR
set dir [lindex $argv 0]
set part xc7a100ticsg324-1L
set f [open [file join $dir list.txt]]
set names [split [string trim [read $f]] "\n"]
close $f
set f [open [file join $dir estimate.tsv]]
set estimates [split [string trim [read $f]] "\n"]
close $f
set out [open [file join $dir vivado.tsv] w]
puts [format "%-12s %16s %16s %10s" name "luts est/viv" "carry4 est/viv" "dsp est/viv"]
foreach name $names line $estimates {
    read_verilog [file join $dir $name.v]
    synth_design -mode out_of_context -top $name -part $part -quiet
    opt_design -quiet
    regexp {\|\s*Slice LUTs\*?\s*\|\s*(\d+)} [report_utilization -return_string] -> luts
    set carry [llength [get_cells -hier -quiet -filter {REF_NAME == CARRY4}]]
    set dsp [llength [get_cells -hier -quiet -filter {REF_NAME =~ DSP48*}]]
    regexp {luts=(\d+)\tcarry4=(\d+)\tdsp=(\d+)} $line -> eluts ecarry edsp
    puts $out "$name\tluts=$luts\tcarry4=$carry\tdsp=$dsp"
    puts [format "%-12s %16s %16s %10s" $name "$eluts/$luts" "$ecarry/$carry" "$edsp/$dsp"]
    close_design
}
close $out
