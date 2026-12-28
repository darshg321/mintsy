// All four ways to read a pad, and both edges.
module top(input iclk, input ce, input hold, inout [3:0] pad, output [3:0] first, output [3:0] second);
  parameter NEG = 0;
  genvar i;
  generate for (i = 0; i < 4; i = i + 1) begin : g
    localparam [5:0] KIND = i;
    SB_IO #(.PIN_TYPE(KIND), .NEG_TRIGGER(NEG)) io (.PACKAGE_PIN(pad[i]), .LATCH_INPUT_VALUE(hold), .CLOCK_ENABLE(ce),
      .INPUT_CLK(iclk), .D_IN_0(first[i]), .D_IN_1(second[i]));
  end endgenerate
endmodule
