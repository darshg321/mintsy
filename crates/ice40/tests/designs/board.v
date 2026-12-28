// What a chip shows at its pads: plain logic, tristate, DDR, a clock from outside, the LED driver.
module top(input a, output y, input oe, inout pad, output seen, output ddr, output blink, input outside, output third,
           output RGB0, output RGB1, output RGB2);
  wire clk;
  SB_HFOSC #(.CLKHF_DIV("0b10")) osc (.CLKHFEN(1'b1), .CLKHFPU(1'b1), .CLKHF(clk));
  reg [9:0] c = 0;
  always @(posedge clk) c <= c + 1;
  assign blink = c[9];
  assign y = !a;

  SB_IO #(.PIN_TYPE(6'b1010_01), .PULLUP(1'b1)) io (
    .PACKAGE_PIN(pad), .OUTPUT_ENABLE(oe), .D_OUT_0(1'b0), .D_IN_0(seen));
  SB_IO #(.PIN_TYPE(6'b0100_00)) out (
    .PACKAGE_PIN(ddr), .OUTPUT_CLK(clk), .CLOCK_ENABLE(1'b1), .D_OUT_0(1'b1), .D_OUT_1(1'b0));

  wire global;
  SB_GB_IO #(.PIN_TYPE(6'b0000_01)) gb (.PACKAGE_PIN(outside), .GLOBAL_BUFFER_OUTPUT(global));
  reg [1:0] t = 0;
  always @(posedge global) t <= t == 2 ? 0 : t + 1;
  assign third = t == 2;

  SB_RGBA_DRV #(.CURRENT_MODE("0b1"), .RGB0_CURRENT("0b000001"), .RGB1_CURRENT("0b000111"), .RGB2_CURRENT("0b111111")) rgb (
    .CURREN(1'b1), .RGBLEDEN(1'b1), .RGB0PWM(!a), .RGB1PWM(a), .RGB2PWM(1'b1), .RGB0(RGB0), .RGB1(RGB1), .RGB2(RGB2));
endmodule
