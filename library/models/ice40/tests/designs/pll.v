// A PLL that makes 25.125 MHz from 12 MHz (the figures of icepll), fed by the oscillator or by a pad.
module top(input reset, input outside, output locked, output half, output raw);
  parameter FROM_PAD = 0;
  wire osc, fast;
  SB_HFOSC #(.CLKHF_DIV("0b10")) hf (.CLKHFEN(1'b1), .CLKHFPU(1'b1), .CLKHF(osc));
  generate if (FROM_PAD)
    SB_PLL40_PAD #(.FEEDBACK_PATH("SIMPLE"), .DIVR(4'd0), .DIVF(7'd66), .DIVQ(3'd5), .FILTER_RANGE(3'd1)) pll (
      .PACKAGEPIN(outside), .PLLOUTGLOBAL(fast), .RESETB(!reset), .BYPASS(1'b0), .LOCK(locked));
  else
    SB_PLL40_CORE #(.FEEDBACK_PATH("SIMPLE"), .DIVR(4'd0), .DIVF(7'd66), .DIVQ(3'd5), .FILTER_RANGE(3'd1)) pll (
      .REFERENCECLK(osc), .PLLOUTGLOBAL(fast), .RESETB(!reset), .BYPASS(1'b0), .LOCK(locked));
  endgenerate
  reg [7:0] f = 0;
  always @(posedge fast) f <= f + 1;
  assign half = f[7];
  reg [7:0] r = 0;
  always @(posedge osc) r <= r + 1;
  assign raw = r[7];
endmodule
