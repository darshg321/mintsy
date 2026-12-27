// All twelve ways to drive a pad: double rate, registered, direct, inverted; always, enabled, registered enable.
module top(input oclk, input ce, input oe, input d0, input d1, inout [11:0] pad);
  parameter NEG = 0;
  genvar i;
  generate for (i = 0; i < 12; i = i + 1) begin : g
    localparam [5:0] KIND = ((i + 4) << 2) | 1;
    SB_IO #(.PIN_TYPE(KIND), .NEG_TRIGGER(NEG)) io (.PACKAGE_PIN(pad[i]), .CLOCK_ENABLE(ce), .OUTPUT_CLK(oclk),
      .OUTPUT_ENABLE(oe), .D_OUT_0(d0), .D_OUT_1(d1));
  end endgenerate
endmodule
